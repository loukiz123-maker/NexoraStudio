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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderProfile {
    #[default]
    Fast,
    Balanced,
    Quality,
}

impl RenderProfile {
    /// Локализованная подпись профиля (ключи `export.profile_*` —
    /// те же тексты, что в комбобоксе страницы «Экспорт»).
    pub fn label_for(self, lang: crate::i18n::Lang) -> &'static str {
        crate::i18n::tr(
            lang,
            match self {
                Self::Fast => "export.profile_fast",
                Self::Balanced => "export.profile_balanced",
                Self::Quality => "export.profile_quality",
            },
        )
    }

    fn encoder_preset(self) -> &'static str {
        match self {
            Self::Fast => "veryfast",
            Self::Balanced => "medium",
            Self::Quality => "slow",
        }
    }

    fn crf(self) -> u8 {
        match self {
            Self::Fast => 22,
            Self::Balanced => 20,
            Self::Quality => 18,
        }
    }
}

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
    #[serde(default)]
    pub favorite: bool,
    /// Статичное изображение (png/jpg/…): один кадр, на таймлайне —
    /// клип заданной длительности. В проектах до v7 поля нет — false.
    #[serde(default)]
    pub is_image: bool,
}

impl Media {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

/// Нейтральный множитель громкости по умолчанию (дорожка или мастер).
pub fn default_track_volume() -> f64 {
    1.0
}

/// Настройки дорожки таймлайна, сохраняемые в проекте (формат v5; поля
/// с serde-default, поэтому проекты v1–v4 загружаются с нейтральными
/// значениями). Индексация — по абсолютному номеру дорожки: сначала все
/// видеодорожки, затем аудиодорожки.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackControl {
    /// Запрет любых правок клипов этой дорожки (модель и UI).
    #[serde(default)]
    pub locked: bool,
    /// Дорожка не слышна ни в предпросмотре, ни в экспорте.
    #[serde(default)]
    pub muted: bool,
    /// Соло: для видео — видна только соло-видеодорожка; для аудио —
    /// слышна только соло-аудиодорожка.
    #[serde(default)]
    pub solo: bool,
    /// Видеодорожка скрыта: картинка не рендерится, звук дорожки при этом
    /// сохраняется (если дорожка не muted). Для аудиодорожек игнорируется.
    #[serde(default)]
    pub hidden: bool,
    /// Громкость дорожки (формат v7): множитель к громкости клипов
    /// дорожки в предпросмотре и экспорте. В проектах v1–v6 поля нет —
    /// нейтральная единица.
    #[serde(default = "default_track_volume")]
    pub volume: f64,
    /// Стереопанорама дорожки: −1 влево, 0 центр, +1 вправо
    /// (constant-power закон, моно-вывод игнорирует). В проектах
    /// без поля — центр.
    #[serde(default)]
    pub pan: f64,
}

impl Default for TrackControl {
    fn default() -> Self {
        Self {
            locked: false,
            muted: false,
            solo: false,
            hidden: false,
            volume: default_track_volume(),
            pan: 0.0,
        }
    }
}

/// Приводит список настроек дорожек к ровно `total` записям: недостающие
/// дополняются нейтральными, лишние (от удалённого/уменьшенного проекта)
/// отбрасываются. Никогда не меняет уже сохранённые значения.
pub fn normalize_track_controls(mut tracks: Vec<TrackControl>, total: usize) -> Vec<TrackControl> {
    tracks.resize(total, TrackControl::default());
    tracks.truncate(total);
    tracks
}

pub fn control_for(tracks: &[TrackControl], track: usize) -> TrackControl {
    tracks.get(track).copied().unwrap_or_default()
}

/// Видимость видеодорожки в предпросмотре и экспорте: скрытая дорожка не
/// видна; если у какой-либо видеодорожки включён solo — видны только solo.
pub fn video_track_visible(tracks: &[TrackControl], track: usize, video_tracks: usize) -> bool {
    if track >= video_tracks {
        return false;
    }
    let control = control_for(tracks, track);
    if control.hidden {
        return false;
    }
    let any_video_solo = tracks
        .iter()
        .enumerate()
        .any(|(index, entry)| index < video_tracks && entry.solo);
    !any_video_solo || control.solo
}

/// Слышимость дорожки в предпросмотре и экспорте. Muted никогда не слышен.
/// Если включён solo у аудиодорожки: аудиодорожки слышны только соло, а
/// встроенный звук видеодорожек (в том числе V1) не слышен. Solo на
/// видеодорожках на звук не влияет.
pub fn track_audio_audible(tracks: &[TrackControl], track: usize, video_tracks: usize) -> bool {
    let control = control_for(tracks, track);
    if control.muted {
        return false;
    }
    let any_audio_solo = tracks
        .iter()
        .enumerate()
        .any(|(index, entry)| index >= video_tracks && entry.solo);
    if track < video_tracks {
        !any_audio_solo
    } else {
        !any_audio_solo || control.solo
    }
}

/// Итоговая громкость клипа: громкость клипа × громкость его дорожки ×
/// мастер-громкость проекта. Слышимость (mute/solo) определяет отдельно
/// `track_audio_audible`; здесь только линейный множитель для фильтров.
pub fn audible_volume(clip: &Clip, tracks: &[TrackControl], master_volume: f64) -> f64 {
    clip.volume * control_for(tracks, clip.track).volume * master_volume
}

/// Constant-power gains панорамы: pan −1..=1 → (левый, правый),
/// сумма квадратов всегда 1 (уровень не прыгает при движении ручки,
/// в центре — по 0.7071 на канал).
pub fn pan_gains(pan: f64) -> (f64, f64) {
    let pan = if pan.is_finite() {
        pan.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let angle = (pan + 1.0) * std::f64::consts::FRAC_PI_4;
    (angle.cos(), angle.sin())
}

/// Фильтр панорамы для стерео-графа; для моно — пустая строка.
/// Применяется всегда (и в центре): иначе стык «без фильтра →
/// с фильтром» давал бы скачок уровня на 3 дБ.
pub fn pan_filter(pan: f64, stereo: bool) -> String {
    if !stereo {
        return String::new();
    }
    let (left, right) = pan_gains(pan);
    format!(",pan=stereo|FL={left:.4}*FL|FR={right:.4}*FR")
}

/// Панорамный фильтр дорожки клипа по её TrackControl.
pub fn track_pan_filter(track: usize, tracks: &[TrackControl], stereo: bool) -> String {
    pan_filter(control_for(tracks, track).pan, stereo)
}

/// Подпись панорамы для UI: «C», «L0.5», «R0.3».
pub fn format_pan(pan: f64) -> String {
    let pan = if pan.is_finite() {
        pan.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    if pan.abs() < 0.05 {
        "C".to_owned()
    } else if pan < 0.0 {
        format!("L{:.1}", -pan)
    } else {
        format!("R{pan:.1}")
    }
}

/// Границы фейдеров громкости в децибелах: −60 дБ — практическая
/// тишина (точный ноль — отдельным случаем на нижнем краю), +12 дБ —
/// подъём почти вчетверо (старые проекты с gain ≤ 2.0 остаются внутри).
pub const DB_SLIDER_MIN: f64 = -60.0;
pub const DB_SLIDER_MAX: f64 = 12.0;

/// Линейный гейн → децибелы для фейдера: 0 и тише отображаются на
/// нижнем краю шкалы.
pub fn gain_to_db(gain: f64) -> f64 {
    if gain <= 0.0 || !gain.is_finite() {
        return DB_SLIDER_MIN;
    }
    (20.0 * gain.log10()).clamp(DB_SLIDER_MIN, DB_SLIDER_MAX)
}

/// Децибелы фейдера → линейный гейн: нижний край шкалы — точный ноль,
/// иначе потребители (немая дорожка из старых проектов) не различимы.
pub fn db_to_gain(db: f64) -> f64 {
    if db <= DB_SLIDER_MIN + 0.001 {
        return 0.0;
    }
    10_f64.powf(db.clamp(DB_SLIDER_MIN, DB_SLIDER_MAX) / 20.0)
}

/// Человекочитаемый уровень: «−3.0 дБ», «+6.0 дБ», «−∞ дБ» при нуле.
pub fn format_db(gain: f64) -> String {
    if gain <= 0.0 {
        return "-inf dB".to_owned();
    }
    format!("{:+.1} dB", gain_to_db(gain))
}

/// Компактная подпись значения фейдера: «×0.50 · −6.0 dB».
pub fn format_gain_db(gain: f64) -> String {
    format!("\u{00d7}{gain:.2} ({})", format_db(gain))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectPreset {
    #[default]
    None,
    Monochrome,
    WarmFilm,
    CoolTone,
    Vintage,
    Vignette,
    Sharpen,
    SoftFocus,
}

impl EffectPreset {
    /// Подпись на языке интерфейса (ключи media.fx_* в каталоге i18n).
    pub fn label_for(self, lang: crate::i18n::Lang) -> &'static str {
        crate::i18n::tr(
            lang,
            match self {
                Self::None => "media.fx_none",
                Self::Monochrome => "media.fx_mono",
                Self::WarmFilm => "media.fx_warm",
                Self::CoolTone => "media.fx_cool",
                Self::Vintage => "media.fx_vintage",
                Self::Vignette => "media.fx_vignette",
                Self::Sharpen => "media.fx_sharpen",
                Self::SoftFocus => "media.fx_soft",
            },
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Без эффекта",
            Self::Monochrome => "Чёрно-белый",
            Self::WarmFilm => "Тёплая плёнка",
            Self::CoolTone => "Холодный тон",
            Self::Vintage => "Винтаж",
            Self::Vignette => "Виньетка",
            Self::Sharpen => "Резкость",
            Self::SoftFocus => "Мягкий фокус",
        }
    }

    fn ffmpeg_filter(self, intensity: f64) -> String {
        let amount = if intensity.is_finite() {
            intensity.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if amount <= 0.0001 {
            return String::new();
        }
        match self {
            Self::None => String::new(),
            Self::Monochrome => format!(",hue=s={:.3}", 1.0 - amount),
            Self::WarmFilm => format!(
                ",colorbalance=rs={:.4}:gs={:.4}:bs={:.4}:rm={:.4}:gm={:.4}:bm={:.4}",
                0.08 * amount,
                0.02 * amount,
                -0.08 * amount,
                0.05 * amount,
                0.01 * amount,
                -0.05 * amount
            ),
            Self::CoolTone => format!(
                ",colorbalance=rs={:.4}:gs={:.4}:bs={:.4}:rm={:.4}:gm={:.4}:bm={:.4}",
                -0.06 * amount,
                0.01 * amount,
                0.08 * amount,
                -0.03 * amount,
                0.01 * amount,
                0.05 * amount
            ),
            Self::Vintage => format!(
                ",eq=brightness={:.4}:contrast={:.4}:saturation={:.4}",
                0.03 * amount,
                1.0 + 0.18 * amount,
                1.0 - 0.25 * amount
            ),
            Self::Vignette => format!(",vignette=angle={:.4}", std::f64::consts::PI * amount / 5.0),
            Self::Sharpen => format!(",unsharp=5:5:{:.3}:5:5:0.0", 0.65 * amount),
            Self::SoftFocus => format!(",gblur=sigma={:.3}", 1.1 * amount),
        }
    }
}

/// Вид перехода на стыке двух соседних видеоклипов. Имена для ffmpeg
/// `xfade`: превью (композит и декодер сегмента) и экспорт повторяют
/// одни и те же формулы, паритет проверяется синтетическими тестами.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionKind {
    /// Линейное смешивание двух кадров.
    #[default]
    Crossfade,
    /// Уход в чёрный и проявление из чёрного (старое поведение проектов).
    DipBlack,
    /// Уход в белый и проявление из белого.
    DipWhite,
    /// Новое изображение вытесняет старое справа налево.
    WipeLeft,
    /// Новое изображение вытесняет старое слева направо.
    WipeRight,
    /// Оба кадра сдвигаются влево, новый въезжает справа.
    SlideLeft,
    /// Оба кадра сдвигаются вправо, новый въезжает слева.
    SlideRight,
}

impl TransitionKind {
    pub const ALL: [TransitionKind; 7] = [
        TransitionKind::Crossfade,
        TransitionKind::DipBlack,
        TransitionKind::DipWhite,
        TransitionKind::WipeLeft,
        TransitionKind::WipeRight,
        TransitionKind::SlideLeft,
        TransitionKind::SlideRight,
    ];

    pub fn ffmpeg_name(&self) -> &'static str {
        match self {
            TransitionKind::Crossfade => "fade",
            TransitionKind::DipBlack => "fadeblack",
            TransitionKind::DipWhite => "fadewhite",
            TransitionKind::WipeLeft => "wipeleft",
            TransitionKind::WipeRight => "wiperight",
            TransitionKind::SlideLeft => "slideleft",
            TransitionKind::SlideRight => "slideright",
        }
    }

    /// Подпись на языке интерфейса (ключи media.tr_* в каталоге i18n).
    pub fn label_for(self, lang: crate::i18n::Lang) -> &'static str {
        crate::i18n::tr(
            lang,
            match self {
                TransitionKind::Crossfade => "media.tr_crossfade",
                TransitionKind::DipBlack => "media.tr_dip_black",
                TransitionKind::DipWhite => "media.tr_dip_white",
                TransitionKind::WipeLeft => "media.tr_wipe_left",
                TransitionKind::WipeRight => "media.tr_wipe_right",
                TransitionKind::SlideLeft => "media.tr_slide_left",
                TransitionKind::SlideRight => "media.tr_slide_right",
            },
        )
    }

    pub fn ru_name(&self) -> &'static str {
        match self {
            TransitionKind::Crossfade => "Смешивание",
            TransitionKind::DipBlack => "Через чёрный",
            TransitionKind::DipWhite => "Через белый",
            TransitionKind::WipeLeft => "Вытеснение влево",
            TransitionKind::WipeRight => "Вытеснение вправо",
            TransitionKind::SlideLeft => "Сдвиг влево",
            TransitionKind::SlideRight => "Сдвиг вправо",
        }
    }
}

/// Запрошенный пользователем переход на стыке (правый клип стыка).
/// Длительность — полная ширина окна перехода, центрированного на стыке;
/// фактическая ширина может быть меньше из-за нехватки запасных кадров
/// (`effective_transitions`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipTransition {
    pub kind: TransitionKind,
    #[serde(default = "default_transition_duration")]
    pub duration: f64,
}

/// Горизонтальное выравнивание титра в кадре.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    Left,
    #[default]
    Center,
    Right,
}

/// Анимация появления текста: локальное время клипа, секунды.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextInAnim {
    #[default]
    None,
    Fade,
    /// «Поп»: масштаб с overshoot (easeOutBack), как в AE-пресетах.
    Pop,
    /// Подъём снизу с затуханием (easeOutCubic).
    Rise,
}

/// Анимация ухода текста.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextOutAnim {
    #[default]
    None,
    Fade,
}

fn text_default_white() -> [u8; 3] {
    [255, 255, 255]
}
fn text_default_black() -> [u8; 3] {
    [0, 0, 0]
}
fn text_default_true() -> bool {
    true
}
fn text_default_shadow_offset() -> f32 {
    6.0
}
fn text_default_shadow_alpha() -> f32 {
    0.5
}
fn text_default_box_alpha() -> f32 {
    0.45
}
fn text_default_box_border() -> f32 {
    12.0
}
fn text_default_y_pos() -> f32 {
    0.78
}
fn text_default_anim_duration() -> f32 {
    0.5
}
fn text_default_depth_step() -> f32 {
    2.0
}
fn text_default_depth_angle() -> f32 {
    45.0
}
fn text_default_beat_strength() -> f32 {
    0.25
}

/// Стиль текстового титра клипа в духе AE: цвет/обводка/тень/подложка,
/// выравнивание и позиция, анимации входа-выхода, 2.5D-объём
/// (экструзия слоями по диагонали) и пульс по битам («Авто бит»).
/// Пиксельные величины — в единицах эталона 360p, как `title_size`:
/// на канвасе другой высоты умножаются на h/360 и не меняют смысла
/// старых проектов. `Default` — прежний вид титра (белый на тёмной
/// подложке), поэтому проекты без стиля выглядят как раньше.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
    #[serde(default = "text_default_white")]
    pub color: [u8; 3],
    #[serde(default)]
    pub outline_width: f32,
    #[serde(default = "text_default_black")]
    pub outline_color: [u8; 3],
    #[serde(default)]
    pub shadow: bool,
    #[serde(default = "text_default_shadow_offset")]
    pub shadow_offset: f32,
    #[serde(default = "text_default_shadow_alpha")]
    pub shadow_alpha: f32,
    #[serde(default = "text_default_black")]
    pub shadow_color: [u8; 3],
    #[serde(default = "text_default_true")]
    pub box_enabled: bool,
    #[serde(default = "text_default_box_alpha")]
    pub box_alpha: f32,
    #[serde(default = "text_default_box_border")]
    pub box_border: f32,
    #[serde(default = "text_default_black")]
    pub box_color: [u8; 3],
    #[serde(default)]
    pub align: TextAlign,
    #[serde(default = "text_default_y_pos")]
    pub y_pos: f32,
    #[serde(default)]
    pub in_anim: TextInAnim,
    #[serde(default)]
    pub out_anim: TextOutAnim,
    #[serde(default = "text_default_anim_duration")]
    pub anim_duration: f32,
    /// Слоёв экструзии 2.5D-объёма (0 — плоский текст, максимум 12).
    #[serde(default)]
    pub depth_layers: u32,
    #[serde(default = "text_default_depth_step")]
    pub depth_step: f32,
    /// Направление экструзии, градусы (45 — вниз-вправо).
    #[serde(default = "text_default_depth_angle")]
    pub depth_angle: f32,
    /// Пульс размера по битам аудио клипа («Авто бит»).
    #[serde(default)]
    pub beat_sync: bool,
    #[serde(default = "text_default_beat_strength")]
    pub beat_strength: f32,
    /// Файл шрифта титра (абсолютный путь); `None` — стандартный
    /// (`title_font_prefix`). Отсутствующий файл — фолбэк туда же.
    #[serde(default)]
    pub font: Option<String>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            color: text_default_white(),
            outline_width: 0.0,
            outline_color: text_default_black(),
            shadow: false,
            shadow_offset: text_default_shadow_offset(),
            shadow_alpha: text_default_shadow_alpha(),
            shadow_color: text_default_black(),
            box_enabled: true,
            box_alpha: text_default_box_alpha(),
            box_border: text_default_box_border(),
            box_color: text_default_black(),
            align: TextAlign::Center,
            y_pos: text_default_y_pos(),
            in_anim: TextInAnim::None,
            out_anim: TextOutAnim::None,
            anim_duration: text_default_anim_duration(),
            depth_layers: 0,
            depth_step: text_default_depth_step(),
            depth_angle: text_default_depth_angle(),
            beat_sync: false,
            beat_strength: text_default_beat_strength(),
            font: None,
        }
    }
}

impl TextStyle {
    /// Кламп всех числовых полей в допустимые диапазоны (значения из
    /// повреждённых/ручных правок JSON не ломают фильтр-граф).
    pub fn sanitized(&self) -> TextStyle {
        let finite = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
        TextStyle {
            outline_width: finite(self.outline_width, 0.0).clamp(0.0, 32.0),
            shadow_offset: finite(self.shadow_offset, 6.0).clamp(0.0, 48.0),
            shadow_alpha: finite(self.shadow_alpha, 0.5).clamp(0.0, 1.0),
            box_alpha: finite(self.box_alpha, 0.45).clamp(0.0, 1.0),
            box_border: finite(self.box_border, 12.0).clamp(0.0, 64.0),
            y_pos: finite(self.y_pos, 0.78).clamp(0.0, 1.0),
            anim_duration: finite(self.anim_duration, 0.5).clamp(0.1, 2.0),
            depth_layers: self.depth_layers.min(12),
            depth_step: finite(self.depth_step, 2.0).clamp(0.0, 12.0),
            depth_angle: finite(self.depth_angle, 45.0),
            beat_strength: finite(self.beat_strength, 0.25).clamp(0.0, 0.6),
            font: self.font.clone(),
            ..*self
        }
    }
}

/// Точки кривой по умолчанию: линейная (без изменений).
fn default_curve_points() -> Vec<(f64, f64)> {
    vec![(0.0, 0.0), (1.0, 1.0)]
}

/// RGB-кривые коррекции клипа: мастер и три канала, точки (x — вход,
/// y — выход) в диапазоне 0..1. Поле клипа `None` — кривых нет.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorCurves {
    #[serde(default = "default_curve_points")]
    pub master: Vec<(f64, f64)>,
    #[serde(default = "default_curve_points")]
    pub r: Vec<(f64, f64)>,
    #[serde(default = "default_curve_points")]
    pub g: Vec<(f64, f64)>,
    #[serde(default = "default_curve_points")]
    pub b: Vec<(f64, f64)>,
}

impl Default for ColorCurves {
    fn default() -> Self {
        Self {
            master: default_curve_points(),
            r: default_curve_points(),
            g: default_curve_points(),
            b: default_curve_points(),
        }
    }
}

impl ColorCurves {
    /// Санитизированная копия канала: нечисловые точки отбрасываются,
    /// координаты клампятся в 0..1, сортировка по x, дубликаты x
    /// схлопываются (первая выигрывает). Меньше двух точек — линейная.
    fn sanitized_points(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
        let mut clean: Vec<(f64, f64)> = points
            .iter()
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .map(|(x, y)| (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
            .collect();
        clean.sort_by(|a, b| a.0.total_cmp(&b.0));
        clean.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
        if clean.len() < 2 {
            return default_curve_points();
        }
        clean
    }

    fn is_identity(points: &[(f64, f64)]) -> bool {
        let clean = Self::sanitized_points(points);
        clean.len() == 2
            && clean[0].0.abs() < 1e-9
            && clean[0].1.abs() < 1e-9
            && (clean[1].0 - 1.0).abs() < 1e-9
            && (clean[1].1 - 1.0).abs() < 1e-9
    }

    fn points_arg(points: &[(f64, f64)]) -> String {
        Self::sanitized_points(points)
            .iter()
            .map(|(x, y)| format!("{x:.3}/{y:.3}"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Фильтр кривых для графа клипа: пусто при отсутствии кривых или
/// полностью линейных; иначе `,curves=all='…':r='…'` только с
/// изменёнными каналами. Один билдер на все четыре пути вывода —
/// паритет превью/воспроизведения/экспорта по построению.
/// Порядок в цепочке: eq → colorbalance → curves → эффекты/титры.
pub fn color_curves_filter(clip: &Clip) -> String {
    let Some(curves) = &clip.curves else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    if !ColorCurves::is_identity(&curves.master) {
        parts.push(format!("all='{}'", ColorCurves::points_arg(&curves.master)));
    }
    for (name, points) in [("r", &curves.r), ("g", &curves.g), ("b", &curves.b)] {
        if !ColorCurves::is_identity(points) {
            parts.push(format!("{name}='{}'", ColorCurves::points_arg(points)));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(",curves={}", parts.join(":"))
    }
}

/// Режим интерполяции таблицы lut3d в FFmpeg.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LutInterp {
    Nearest,
    Trilinear,
    Tetrahedral,
}

impl Default for LutInterp {
    fn default() -> Self {
        Self::Trilinear
    }
}

impl LutInterp {
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::Nearest => "nearest",
            Self::Trilinear => "trilinear",
            Self::Tetrahedral => "tetrahedral",
        }
    }
}

fn default_lut_strength() -> f64 {
    1.0
}

/// LUT клипа: только путь к `.cube` и метаданные импорта. Сами данные
/// таблицы хранятся в файле и читаются FFmpeg при рендере (как
/// исходники медиа хранятся по путям в проекте).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipLut {
    pub path: String,
    pub title: String,
    pub size: u32,
    /// Режим интерполяции; у проектов без поля — trilinear.
    #[serde(default)]
    pub interp: LutInterp,
    /// Сила LUT: 1.0 — полная таблица, 0.0 — выключен, между —
    /// микс с оригиналом. У проектов без поля — 1.0.
    #[serde(default = "default_lut_strength")]
    pub strength: f64,
}

/// Разбор заголовка `.cube` (Adobe/Iridas): TITLE, LUT_3D_SIZE и
/// строки данных (три конечных числа). Возвращает (размер, название).
/// Ошибки — человекочитаемые, для статуса UI.
pub fn parse_cube_lut(text: &str) -> Result<(u32, String), String> {
    let mut size: Option<u32> = None;
    let mut title = String::new();
    let mut data_rows = 0usize;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("TITLE") {
            if title.is_empty() {
                title = rest.trim().trim_matches('"').to_string();
            }
            continue;
        }
        if line.starts_with("LUT_1D_SIZE") {
            return Err("поддерживаются только 3D LUT (LUT_3D_SIZE)".to_string());
        }
        if let Some(rest) = line.strip_prefix("LUT_3D_SIZE") {
            let n: u32 = rest
                .trim()
                .parse()
                .map_err(|_| "неверный размер LUT_3D_SIZE".to_string())?;
            if !(2..=256).contains(&n) {
                return Err(format!("размер LUT вне диапазона 2..=256: {n}"));
            }
            size = Some(n);
            continue;
        }
        if line.starts_with("LUT_3D_DATA")
            || line.starts_with("DOMAIN_MIN")
            || line.starts_with("DOMAIN_MAX")
        {
            continue;
        }
        let mut values = line.split_whitespace();
        let parsed = (0..3).map(|_| values.next()).collect::<Option<Vec<_>>>();
        let Some(parts) = parsed else {
            return Err(format!("нечисловая строка данных: {line}"));
        };
        let mut ok = true;
        for token in parts {
            match token.parse::<f64>() {
                Ok(v) if v.is_finite() => {}
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            return Err(format!("нечисловая строка данных: {line}"));
        }
        data_rows += 1;
    }
    let Some(size) = size else {
        return Err("не найдена строка LUT_3D_SIZE".to_string());
    };
    let expected = (size as usize).pow(3);
    if data_rows != expected {
        return Err(format!(
            "ожидалось {expected} строк данных для LUT {size}^3, найдено {data_rows}"
        ));
    }
    Ok((size, title))
}

/// Цепочка LUT для графа клипа. Полная сила — линейно
/// `,lut3d=file='…':interp=…`; частичная — ветвление:
/// `,split[a][b];[b]lut3d=…[c];[a][c]blend=all_opacity=<сила>`
/// (первый вход blend — оригинал, второй — LUT-результат).
/// Нет LUT, нет файла или сила 0 — пусто. Порядок в цепочке:
/// eq → colorbalance → curves → lut → эффекты/титры.
pub fn clip_lut_chain(clip: &Clip, orig: &str, lut_branch: &str, mix: &str) -> String {
    let Some(lut) = &clip.lut else {
        return String::new();
    };
    if !std::path::Path::new(&lut.path).is_file() {
        return String::new();
    }
    let strength = if lut.strength.is_finite() {
        lut.strength.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if strength <= 0.0 {
        return String::new();
    }
    let escaped = escape_filter_path(&lut.path);
    let lut3d = format!("lut3d=file='{escaped}':interp={}", lut.interp.ffmpeg_name());
    if strength >= 1.0 {
        format!(",{lut3d}")
    } else {
        format!(
            ",split[{orig}][{lut_branch}];[{lut_branch}]{lut3d}[{mix}];[{orig}][{mix}]blend=all_opacity={strength:.4}"
        )
    }
}

/// Вставить точку кривой: список остаётся отсортированным по x,
/// существующая точка в пределах 1e-6 по x заменяется новой.
pub fn curve_insert_point(points: &[(f64, f64)], x: f64, y: f64) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = points
        .iter()
        .filter(|(px, _)| (px - x).abs() > 1e-6)
        .copied()
        .collect();
    out.push((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)));
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// Убрать ближайшую к (x, y) точку кривой; список из двух точек
/// не урезается (возвращается как есть).
pub fn curve_remove_nearest(points: &[(f64, f64)], x: f64, y: f64) -> Vec<(f64, f64)> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let nearest = points
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = (a.0 - x).powi(2) + (a.1 - y).powi(2);
            let db = (b.0 - x).powi(2) + (b.1 - y).powi(2);
            da.total_cmp(&db)
        })
        .map(|(index, _)| index);
    match nearest {
        Some(index) => points
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .map(|(_, point)| *point)
            .collect(),
        None => points.to_vec(),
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
    #[serde(default)]
    pub effect: EffectPreset,
    #[serde(default = "default_effect_intensity")]
    pub effect_intensity: f64,
    pub lift: [f64; 3],
    pub gamma: [f64; 3],
    pub gain: [f64; 3],
    /// Непрозрачность слоя (формат v7): 1.0 — обычный клип; действует в
    /// превью и экспорте поверх нижележащих слоёв. В проектах v1–v6 поля
    /// нет — полностью непрозрачный клип.
    #[serde(default = "default_clip_opacity")]
    pub opacity: f64,
    pub title: String,
    pub title_size: u32,
    /// Стиль титра; `None` — прежний вид по умолчанию (`TextStyle::default`).
    #[serde(default)]
    pub text_style: Option<TextStyle>,
    /// RGB-кривые коррекции; `None` — кривых нет (прежняя картинка).
    #[serde(default)]
    pub curves: Option<ColorCurves>,
    /// LUT `.cube`; `None` у старых проектов. Отсутствующий файл
    /// фильтр пропускает (см. `clip_lut_chain`).
    #[serde(default)]
    pub lut: Option<ClipLut>,
    #[serde(default)]
    pub transition_in: bool,
    #[serde(default = "default_transition_duration")]
    pub transition_duration: f64,
    /// Вид перехода; `None` у старых проектов (тогда `transition_in`
    /// означает «через чёрный», как раньше). Существование перехода
    /// определяется парой полей `transition_in`/`transition_duration`.
    #[serde(default)]
    pub transition_kind: Option<TransitionKind>,
    /// Группа связанной пары видео↔аудио: клипы с одинаковым link_group на
    /// противоположных сторонах редактируются вместе. None — не связан;
    /// старые проекты без поля загружаются как несвязанные, и приложение
    /// никогда не угадывает связи при загрузке по похожести клипов.
    #[serde(default)]
    pub link_group: Option<u64>,
    /// Ключевые кадры позиции (формат v8): время от начала клипа и
    /// смещение в пикселях эталона 640×360, как transform_x/transform_y.
    /// Пустой список — статичная позиция; в проектах до v8 поля нет.
    #[serde(default)]
    pub transform_keys: Vec<TransformKey>,
}

fn default_transition_duration() -> f64 {
    0.5
}
fn default_effect_intensity() -> f64 {
    1.0
}
fn default_clip_opacity() -> f64 {
    1.0
}

/// Фактический переход на стыке после учёта запасных кадров и соседних
/// переходов. Окно центрировано на стыке: [cut - half, cut + half).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffTransition {
    pub left_id: u64,
    pub right_id: u64,
    pub track: usize,
    pub kind: TransitionKind,
    pub cut: f64,
    pub duration: f64,
    pub half: f64,
}

impl EffTransition {
    pub fn window(&self) -> (f64, f64) {
        (self.cut - self.half, self.cut + self.half)
    }
}

/// Эффективные переходы всех видеодорожек: для каждого стыка соседних
/// клипов, где правый клип запрашивает переход, ширина окна ограничена
/// запасными кадрами слева (конец левого клипа в исходнике) и справа
/// (начало правого), длительностями клипов и тем, что окна одного клипа
/// на входе и выходе не перекрываются. Стыки без кадров для перехода
/// (half < 0.01) в результат не попадают.
pub fn effective_transitions(
    clips: &[Clip],
    media: &[Media],
    video_tracks: usize,
) -> Vec<EffTransition> {
    let mut out = Vec::new();
    let mut track_ids: Vec<usize> = clips
        .iter()
        .map(|clip| clip.track)
        .filter(|track| *track < video_tracks)
        .collect();
    track_ids.sort_unstable();
    track_ids.dedup();
    let handle = |clip: &Clip, after: bool| -> f64 {
        let Some(asset) = media
            .iter()
            .find(|asset| asset.id == clip.media_id && asset.has_video && asset.duration > 0.0)
        else {
            return 0.0;
        };
        let speed = clip.speed.clamp(0.25, 4.0);
        if after {
            ((asset.duration - (clip.source_in + clip.duration * speed)) / speed).max(0.0)
        } else {
            (clip.source_in / speed).max(0.0)
        }
    };
    for track in track_ids {
        let mut row: Vec<&Clip> = clips.iter().filter(|clip| clip.track == track).collect();
        row.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut consumed_at_start = 0.0_f64;
        for pair in row.windows(2) {
            let (left, right) = (pair[0], pair[1]);
            let Some(transition) = right.transition() else {
                consumed_at_start = 0.0;
                continue;
            };
            if left.id == right.id || (left.end() - right.start).abs() > 0.02 {
                consumed_at_start = 0.0;
                continue;
            }
            let half = (transition.duration * 0.5)
                .min(handle(left, true))
                .min(handle(right, false))
                .min((left.duration - consumed_at_start).max(0.0))
                .min(right.duration.max(0.0));
            if !half.is_finite() || half < 0.01 {
                consumed_at_start = 0.0;
                continue;
            }
            out.push(EffTransition {
                left_id: left.id,
                right_id: right.id,
                track,
                kind: transition.kind,
                cut: right.start,
                duration: 2.0 * half,
                half,
            });
            consumed_at_start = half;
        }
    }
    out
}

/// Гейн-кривые звукового окна перехода в локальном времени сегмента:
/// входящий звук — sin-подъём по окну, исходящий — sin-спад; окно
/// задаётся (старт, длительность) в секундах от начала сегмента.
pub fn audio_junction_gain_filter(
    in_win: Option<(f64, f64)>,
    out_win: Option<(f64, f64)>,
) -> String {
    let mut gain = "1".to_owned();
    if let Some((start, dur)) = in_win {
        if dur > 0.0001 {
            gain = format!("min({gain},sin(1.5707963*min(1,max(0,(t-{start:.4})/{dur:.4}))))");
        }
    }
    if let Some((start, dur)) = out_win {
        if dur > 0.0001 {
            gain = format!(
                "min({gain},sin(1.5707963*min(1,max(0,({:.4}-t)/{dur:.4}))))",
                start + dur
            );
        }
    }
    if gain == "1" {
        String::new()
    } else {
        format!(",volume='max(0,{gain})'")
    }
}

pub fn audio_transition_gain_filter(
    duration: f64,
    elapsed: f64,
    fade_in: f64,
    fade_out: f64,
) -> String {
    let duration = if duration.is_finite() {
        duration.max(0.0)
    } else {
        0.0
    };
    let elapsed = if elapsed.is_finite() {
        elapsed.max(0.0)
    } else {
        0.0
    };
    let fade_in = if fade_in.is_finite() {
        fade_in.max(0.0)
    } else {
        0.0
    };
    let fade_out = if fade_out.is_finite() {
        fade_out.max(0.0)
    } else {
        0.0
    };
    if fade_in <= 0.0001 && fade_out <= 0.0001 {
        return String::new();
    }
    let mut gain = "1".to_owned();
    if fade_in > 0.0001 {
        gain = format!("min({gain},sin(1.5707963*min(1,max(0,({elapsed:.4}+t)/{fade_in:.4}))))");
    }
    if fade_out > 0.0001 {
        gain = format!(
            "min({gain},sin(1.5707963*min(1,max(0,({duration:.4}-{elapsed:.4}-t)/{fade_out:.4}))))"
        );
    }
    format!(",volume='max(0,{gain})'")
}

/// Цепочка atempo для любой скорости: каждый фильтр в диапазоне
/// 0.5..2.0 (FFmpeg), произведение факторов равно скорости.
pub fn atempo_chain(speed: f64) -> String {
    let mut rest = if speed.is_finite() && speed > 0.0 {
        speed
    } else {
        1.0
    };
    let mut parts: Vec<String> = Vec::new();
    while rest > 2.0 {
        parts.push("atempo=2.0000".to_owned());
        rest /= 2.0;
    }
    while rest < 0.5 {
        parts.push("atempo=0.5000".to_owned());
        rest /= 0.5;
    }
    parts.push(format!("atempo={rest:.4}"));
    parts.join(",")
}

/// Размер титра в пикселях канваса заданной высоты: сохранённый
/// `title_size` трактуется как пиксели эталона высотой 360p, поэтому
/// относительный размер одинаков в превью и экспорте любого разрешения.
pub fn title_fontsize_px(title_size: u32, canvas_height: u32) -> u32 {
    let authored = title_size.clamp(12, 180) as f64;
    let scaled = authored * canvas_height.max(1) as f64 / FRAME_HEIGHT as f64;
    scaled.round().clamp(1.0, 4096.0) as u32
}

/// Префикс шрифта для drawtext: первый существующий системный шрифт
/// (общий для всех путей вывода — превью, воспроизведение, экспорт).
pub fn title_font_prefix() -> String {
    [
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/NotoSans-Regular.ttf",
    ]
    .iter()
    .find(|candidate| Path::new(candidate).exists())
    .map(|font| format!("fontfile='{font}':"))
    .unwrap_or_default()
}

/// Найденный файл шрифта: имя файла для UI и путь для drawtext.
#[derive(Clone, Debug, PartialEq)]
pub struct TitleFont {
    pub name: String,
    pub path: PathBuf,
}

/// Стандартные корни поиска шрифтов: системные и пользовательские.
pub fn default_title_font_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.join(".fonts"));
        roots.push(home.join(".local/share/fonts"));
    }
    roots
}

/// Рекурсивный поиск шрифтов (ttf/otf/ttc, глубина ≤6, до 1000 штук)
/// по корням; сортировка по имени файла, дубли путей убираются.
pub fn discover_title_fonts(roots: &[PathBuf]) -> Vec<TitleFont> {
    let mut found: Vec<TitleFont> = Vec::new();
    let mut stack: Vec<(PathBuf, u32)> = roots.iter().map(|root| (root.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < 6 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let is_font = path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| {
                    ext.eq_ignore_ascii_case("ttf")
                        || ext.eq_ignore_ascii_case("otf")
                        || ext.eq_ignore_ascii_case("ttc")
                })
                .unwrap_or(false);
            if !is_font {
                continue;
            }
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !name.is_empty() {
                found.push(TitleFont { name, path });
                if found.len() >= 1000 {
                    break;
                }
            }
        }
        if found.len() >= 1000 {
            break;
        }
    }
    found.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    found.dedup_by(|a, b| a.path == b.path);
    found
}

/// Префикс шрифта для графа клипа: выбранный файл шрифта при его
/// существовании, иначе стандартный `title_font_prefix`.
pub fn resolved_title_font_prefix(clip: &Clip) -> String {
    if let Some(font) = &clip.resolved_text_style().font {
        if Path::new(font).is_file() {
            return format!("fontfile='{}':", escape_filter_path(font));
        }
    }
    title_font_prefix()
}

fn text_hex(color: [u8; 3]) -> String {
    format!("0x{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}

fn text_darken(color: [u8; 3], factor: f32) -> [u8; 3] {
    color.map(|channel| (channel as f32 * factor).round().clamp(0.0, 255.0) as u8)
}

/// Выражение пульса по битам для множителя размера: регулярная сетка
/// битов схлопывается в одно периодическое `exp(-7*mod(...))` (дёшево
/// на каждый кадр), нерегулярные биты — в сумму затухающих импульсов
/// (кап 96 термов). `tt` — локальное время клипа в выражении.
pub fn beat_pulse_expr(beats: &[f64], tt: &str) -> Option<String> {
    if beats.len() >= 4 {
        let mut intervals: Vec<f64> = beats
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .filter(|value| *value > 0.05)
            .collect();
        intervals.sort_by(|a, b| a.total_cmp(b));
        if !intervals.is_empty() {
            let median = intervals[intervals.len() / 2];
            let consistent = intervals
                .iter()
                .filter(|value| (*value - median).abs() <= median * 0.3)
                .count() as f64
                / intervals.len() as f64
                >= 0.7;
            if (0.2..=2.5).contains(&median) && consistent {
                let phase = beats[0];
                return Some(format!(
                    "exp(-7*if(lt({tt},{phase:.3}),99,mod({tt}-{phase:.3},{median:.3})))"
                ));
            }
        }
    }
    if beats.is_empty() {
        return None;
    }
    let terms: Vec<String> = beats
        .iter()
        .take(96)
        .map(|beat| format!("if(lt({tt},{beat:.3}),0,exp(-7*({tt}-{beat:.3})))"))
        .collect();
    Some(format!("min(1.5,{})", terms.join("+")))
}

/// Темп по сетке битов, BPM по медианному интервалу.
pub fn beat_tempo_bpm(beats: &[f64]) -> Option<f64> {
    let mut intervals: Vec<f64> = beats
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .filter(|value| *value > 0.05 && value.is_finite())
        .collect();
    if intervals.len() < 2 {
        return None;
    }
    intervals.sort_by(|a, b| a.total_cmp(b));
    let median = intervals[intervals.len() / 2];
    if median > 0.05 {
        Some(60.0 / median)
    } else {
        None
    }
}

/// Полная цепочка drawtext-фильтров титра клипа (стиль, 2.5D-объём,
/// анимации, пульс по битам) — единственная реализация для превью,
/// воспроизведения и экспорта, поэтому все пути вывода совпадают
/// по построению. `t_offset` — сколько секунд локального времени
/// клипа уже прошло на старте сегмента (handle-расширения дают
/// отрицательный сдвиг). `beats` — биты в локальном времени клипа.
/// Уникальный временный путь файла титра: префикс + pid + монотонный
/// счётчик процесса + сегмент. Раньше имя было только pid+сегмент —
/// параллельные тесты/экспорты попадали в один файл: drawtext читал
/// его, пока другой рендер удалял после себя (флейк CI: «Cannot read
/// file … No such file or directory»).
fn unique_title_temp_path(prefix: &str, segment: usize) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "{prefix}-{}-{serial}-{segment}.txt",
        std::process::id()
    ))
}

pub fn title_chain(
    escaped_textfile: &str,
    font_prefix: &str,
    clip: &Clip,
    canvas_h: u32,
    t_offset: f64,
    beats: &[f64],
) -> String {
    if clip.title.trim().is_empty() {
        return String::new();
    }
    let style = clip.resolved_text_style().sanitized();
    let k = canvas_h.max(1) as f32 / FRAME_HEIGHT as f32;
    let base_fs = title_fontsize_px(clip.title_size, canvas_h) as f64;
    let tt = if t_offset.abs() < 0.0001 {
        "t".to_owned()
    } else {
        format!("(t+{t_offset:.4})")
    };
    let mut fs_terms: Vec<String> = vec![format!("{base_fs:.1}")];
    if style.in_anim == TextInAnim::Pop {
        let x = format!("clip({tt}/{:.4},0,1)", style.anim_duration);
        fs_terms.push(format!(
            "max(0.05,1+2.70158*pow({x}-1,3)+1.70158*pow({x}-1,2))"
        ));
    }
    if style.beat_sync && !beats.is_empty() {
        if let Some(pulse) = beat_pulse_expr(beats, &tt) {
            fs_terms.push(format!("(1+{:.3}*({pulse}))", style.beat_strength));
        }
    }
    let fontsize = if fs_terms.len() == 1 {
        fs_terms[0].clone()
    } else {
        format!("'{}'", fs_terms.join("*"))
    };
    let mut alpha_terms: Vec<String> = Vec::new();
    match style.in_anim {
        TextInAnim::Fade => {
            alpha_terms.push(format!("clip({tt}/{:.4},0,1)", style.anim_duration));
        }
        TextInAnim::Pop => {
            alpha_terms.push(format!("clip({tt}/{:.4},0,1)", style.anim_duration * 0.6));
        }
        TextInAnim::None | TextInAnim::Rise => {}
    }
    if style.out_anim == TextOutAnim::Fade && clip.duration > 0.05 {
        alpha_terms.push(format!(
            "clip(({:.4}-{tt})/{:.4},0,1)",
            clip.duration, style.anim_duration
        ));
    }
    let alpha_opt = if alpha_terms.is_empty() {
        String::new()
    } else {
        format!(":alpha='{}'", alpha_terms.join("*"))
    };
    let pad = 14.0 * k;
    let x_base = match style.align {
        TextAlign::Left => format!("{pad:.1}"),
        TextAlign::Center => "(w-text_w)/2".to_owned(),
        TextAlign::Right => format!("w-text_w-{pad:.1}"),
    };
    let y_base = if style.in_anim == TextInAnim::Rise {
        let x = format!("clip({tt}/{:.4},0,1)", style.anim_duration);
        format!(
            "h*{:.4}-(1-(1-pow(1-{x},3)))*{:.1}",
            style.y_pos,
            base_fs * 1.5
        )
    } else {
        format!("h*{:.4}", style.y_pos)
    };
    let draw = |color: String, dx: f32, dy: f32, extra: &str| -> String {
        let x = if dx.abs() < 0.01 {
            x_base.clone()
        } else {
            format!("({x_base}+{dx:.1})")
        };
        let y = if dy.abs() < 0.01 {
            y_base.clone()
        } else {
            format!("({y_base}+{dy:.1})")
        };
        format!(
            ",drawtext={font_prefix}textfile='{escaped_textfile}':fontcolor={color}:fontsize={fontsize}{alpha_opt}:x={x}:y={y}{extra}:expansion=none"
        )
    };
    let mut chain = String::new();
    if style.shadow {
        let offset = style.shadow_offset * k;
        chain.push_str(&draw(
            format!("{}@{:.3}", text_hex(style.shadow_color), style.shadow_alpha),
            offset,
            offset,
            "",
        ));
    }
    let (sin, cos) = style.depth_angle.to_radians().sin_cos();
    for layer in (1..=style.depth_layers).rev() {
        let depth = layer as f32;
        let dx = cos * style.depth_step * k * depth;
        let dy = sin * style.depth_step * k * depth;
        let shade = (1.0 - 0.055 * depth).clamp(0.3, 1.0);
        chain.push_str(&draw(text_hex(text_darken(style.color, shade)), dx, dy, ""));
    }
    let mut extra = String::new();
    if style.outline_width > 0.05 {
        extra.push_str(&format!(
            ":borderw={:.1}:bordercolor={}",
            style.outline_width * k,
            text_hex(style.outline_color)
        ));
    }
    if style.box_enabled {
        extra.push_str(&format!(
            ":box=1:boxcolor={}@{:.3}:boxborderw={:.1}",
            text_hex(style.box_color),
            style.box_alpha,
            style.box_border * k
        ));
    }
    chain.push_str(&draw(text_hex(style.color), 0.0, 0.0, &extra));
    chain
}

/// Биты клипа в локальном времени таймлайна (исходные времена
/// анализа делятся на скорость): пусто, когда стиль не просит
/// пульс или аудио недоступно. Экспортный путь: вызывается в
/// воркере рендера, анализ одного клипа — доли секунды.
pub fn clip_beats_local(clip: &Clip, source_path: &Path) -> Vec<f64> {
    if !clip.resolved_text_style().beat_sync {
        return Vec::new();
    }
    let speed = clip.speed.clamp(0.25, 4.0);
    detect_beats(source_path, clip.source_in, clip.duration * speed)
        .into_iter()
        .map(|beat| beat / speed)
        .collect()
}

/// Потоковый детектор битов («Авто бит»): декодирует аудио в моно
/// 8 кГц одним проходом (память — только огибающая энергии по
/// 10-мс хопам, анализ ограничен 180 с), пики новизны энергии —
/// кандидаты в биты с минимальным интервалом 180 мс. Возвращает
/// времена в секундах от начала анализируемого окна; биты молчащего
/// или отсутствующего аудио — пустой вектор.
pub fn detect_beats(path: &Path, from: f64, dur: f64) -> Vec<f64> {
    use std::io::Read;
    let from = from.max(0.0);
    let dur = dur.clamp(0.2, 180.0);
    let mut child = match Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-ss",
            &format!("{from:.3}"),
            "-i",
            &path.to_string_lossy(),
            "-t",
            &format!("{dur:.3}"),
            "-vn",
            "-ac",
            "1",
            "-ar",
            "8000",
            "-f",
            "s16le",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return Vec::new(),
    };
    let mut pcm: Vec<u8> = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.by_ref().take(4_000_000).read_to_end(&mut pcm);
    }
    let _ = child.wait();
    const HOP: usize = 80; // 10 мс при 8 кГц
    let samples: Vec<i16> = pcm
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    if samples.len() < HOP * 30 {
        return Vec::new();
    }
    let mut energies: Vec<f64> = Vec::with_capacity(samples.len() / HOP);
    for hop in samples.chunks(HOP) {
        let energy: f64 = hop
            .iter()
            .map(|sample| {
                let value = *sample as f64 / 32768.0;
                value * value
            })
            .sum::<f64>()
            / hop.len().max(1) as f64;
        energies.push(energy);
    }
    let mut sorted = energies.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median_energy = sorted[sorted.len() / 2];
    let mut novelty: Vec<f64> = vec![0.0; energies.len()];
    for index in 1..energies.len() {
        novelty[index] = (energies[index] - energies[index - 1]).max(0.0);
    }
    for index in 1..novelty.len().saturating_sub(1) {
        novelty[index] = (novelty[index - 1] + novelty[index] * 2.0 + novelty[index + 1]) / 4.0;
    }
    let max_novelty = novelty.iter().copied().fold(0.0_f64, f64::max);
    if max_novelty <= 0.0 {
        return Vec::new();
    }
    let threshold = max_novelty * 0.35;
    let mut beats: Vec<f64> = Vec::new();
    let mut last_hop = -100_000_i64;
    for index in 1..novelty.len().saturating_sub(1) {
        if novelty[index] <= threshold
            || novelty[index] < novelty[index - 1]
            || novelty[index] < novelty[index + 1]
            || energies[index] <= median_energy * 3.0
        {
            continue;
        }
        let hop_index = index as i64;
        if hop_index - last_hop < 18 {
            continue;
        }
        last_hop = hop_index;
        beats.push(index as f64 * 0.01);
        if beats.len() >= 1024 {
            break;
        }
    }
    beats
}

/// Рабочий размер канваса превью: вписывает пропорции проекта в монитор
/// (физические пиксели), но не превышает разрешение проекта. Без
/// известного монитора — коробка 640x360.
pub fn preview_canvas_size(
    project_w: u32,
    project_h: u32,
    monitor_w: u32,
    monitor_h: u32,
) -> (u32, u32) {
    let (project_w, project_h) = (project_w.max(2), project_h.max(2));
    let (box_w, box_h) = if monitor_w >= 16 && monitor_h >= 16 {
        (monitor_w, monitor_h)
    } else {
        (640, 360)
    };
    let scale = (box_w as f64 / project_w as f64)
        .min(box_h as f64 / project_h as f64)
        .min(1.0);
    let even = |value: f64| -> u32 { ((value / 2.0).round() as u32 * 2).max(2) };
    (
        even(project_w as f64 * scale),
        even(project_h as f64 * scale),
    )
}

/// Размер кадра при воспроизведении по настройке качества: «auto» —
/// половинный в игре (полный размер даёт вызывающий для паузы),
/// «full»/«half»/«quarter» — фиксированные доли.
pub fn preview_playback_size(full: (u32, u32), quality: &str, playing: bool) -> (u32, u32) {
    let factor = match quality {
        "full" => 1.0,
        "half" => 0.5,
        "quarter" => 0.25,
        _ => {
            if playing {
                0.5
            } else {
                1.0
            }
        }
    };
    let even = |value: u32| -> u32 { (((value as f64 * factor) / 2.0).round() as u32 * 2).max(2) };
    (even(full.0), even(full.1))
}

fn default_speed() -> f64 {
    1.0
}

impl Clip {
    /// Запрошенный переход этого клипа (он является правым клипом стыка).
    /// Эффективный стиль титра: сохранённый или дефолтный прежний вид.
    pub fn resolved_text_style(&self) -> TextStyle {
        self.text_style.clone().unwrap_or_default()
    }

    pub fn transition(&self) -> Option<ClipTransition> {
        if self.transition_in {
            Some(ClipTransition {
                kind: self.transition_kind.unwrap_or(TransitionKind::DipBlack),
                duration: self.transition_duration.clamp(0.1, 2.0),
            })
        } else {
            None
        }
    }

    pub fn set_transition(&mut self, transition: Option<ClipTransition>) {
        match transition {
            Some(transition) => {
                self.transition_in = true;
                self.transition_kind = Some(transition.kind);
                self.transition_duration = transition.duration.clamp(0.1, 2.0);
            }
            None => {
                self.transition_in = false;
                self.transition_kind = None;
            }
        }
    }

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
        Self {
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            lift: [0.0; 3],
            gamma: [0.0; 3],
            gain: [0.0; 3],
        }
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

/// Участие слоя в переходе на стыке. `progress` — положение внутри окна
/// в момент запроса кадра (для статичного композита паузы); `offset` и
/// `duration` — окно в локальном времени сегмента декодера.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerBlend {
    pub kind: TransitionKind,
    pub progress: f64,
    pub offset: f64,
    pub duration: f64,
}

pub struct PreviewLayer {
    pub path: PathBuf,
    pub source_at: f64,
    pub clip: Clip,
    pub transition_gain: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    pub elapsed: f64,
    /// Слой — входящий партнёр перехода (правый клип стыка).
    pub blend_in: Option<LayerBlend>,
    /// Слой — исходящий партнёр перехода (левый клип стыка).
    pub blend_out: Option<LayerBlend>,
    /// Биты аудио клипа в локальном времени таймлайна — для пульса
    /// текста («Авто бит»); пусто, когда стиль без beat_sync.
    pub text_beats: Vec<f64>,
}

pub struct FrameRequest {
    pub target: PreviewTarget,
    pub path: PathBuf,
    pub at: f64,
    pub generation: u64,
    pub grade: Option<ColorGrade>,
    pub layers: Vec<PreviewLayer>,
    pub width: u32,
    pub height: u32,
    pub use_vaapi: bool,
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
        Self {
            state: Arc::new((
                Mutex::new(FrameRequestState {
                    source: None,
                    timeline: None,
                    closed: false,
                }),
                Condvar::new(),
            )),
        }
    }

    pub fn push(&self, request: FrameRequest) {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.closed {
            return;
        }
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
            if let Some(request) = state.timeline.take().or_else(|| state.source.take()) {
                return Some(request);
            }
            if state.closed {
                return None;
            }
            state = wake
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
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
    pub width: u32,
    pub height: u32,
    pub error: Option<String>,
}

/// Расширение статичного изображения. Такой вход FFmpeg открывает как
/// один кадр — для превью и экспорта его зацикливают `-loop 1`.
pub fn path_looks_like_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff" | "avif"
            )
        })
}

fn push_image_loop_args(args: &mut Vec<String>) {
    args.extend(["-loop".into(), "1".into(), "-framerate".into(), "25".into()]);
}

/// Размер превью статичного изображения: вписан в 1280x720, стороны чётные.
pub fn still_image_target_size(src_width: u32, src_height: u32) -> (u32, u32) {
    let (w, h) = if src_width == 0 || src_height == 0 {
        (1280, 720)
    } else {
        (src_width, src_height)
    };
    let factor = (1280.0 / w as f64).min(720.0 / h as f64);
    let tw = (((w as f64 * factor).round() as u32) / 2 * 2).max(2);
    let th = (((h as f64 * factor).round() as u32) / 2 * 2).max(2);
    (tw, th)
}

/// Эталонный канвас трансформации клипа: сохранённые значения «Смещение
/// X/Y» — пиксели именно этого канваса. При рендере на канвасе другого
/// размера смещение масштабируется пропорционально, поэтому превью
/// (640x360) и экспорт (размер проекта) совпадают геометрически.
pub const TRANSFORM_REFERENCE_WIDTH: f64 = FRAME_WIDTH as f64;
pub const TRANSFORM_REFERENCE_HEIGHT: f64 = FRAME_HEIGHT as f64;

/// Смещение трансформации в пикселях целевого канваса.
pub fn transform_offset_px(value: f64, canvas_span: f64, reference_span: f64) -> f64 {
    if reference_span <= 0.0 {
        return 0.0;
    }
    value * canvas_span / reference_span
}

/// Начало канвасного окна в padded-координатах [`transform_block`]: слой
/// лежит в padded-кадре со смещением (canvas_w, canvas_h), окно
/// центрировано на слое и сдвинуто на (−offset_x, −offset_y).
pub fn transform_crop_origin(
    canvas_w: f64,
    canvas_h: f64,
    layer_w: f64,
    layer_h: f64,
    offset_x: f64,
    offset_y: f64,
) -> (f64, f64) {
    (
        canvas_w + (layer_w - canvas_w) / 2.0 - offset_x,
        canvas_h + (layer_h - canvas_h) / 2.0 - offset_y,
    )
}

/// Фильтр трансформации: паддинг слоя в большой кадр (запас по одному
/// канвасу с каждой стороны), поворот вокруг центра слоя и вырезание
/// канвасного окна, сдвинутого на (−offset_x, −offset_y) пикселей.
/// Слой перед этим НЕ обрезан до канваса: запас масштаба (scale > 1)
/// сохраняется, поэтому малые сдвиги не открывают пустоту по краям;
/// пустота возможна только когда сдвиг превышает запас слоя. Размеры
/// слоя неизвестны статически (соотношение сторон источника), поэтому
/// центрирование окна выражено через in_w/in_h padded-кадра.
fn transform_block(
    canvas_w: u32,
    canvas_h: u32,
    rotation_deg: f64,
    offset_x: f64,
    offset_y: f64,
) -> String {
    format!(
        ",pad=iw+{}:ih+{}:{}:{}:color=black@0,rotate={:.5}*PI/180:ow=iw:oh=ih:c=black@0,crop={}:{}:in_w/2-{:.2}-({:.2}):in_h/2-{:.2}-({:.2})",
        canvas_w * 2,
        canvas_h * 2,
        canvas_w,
        canvas_h,
        rotation_deg,
        canvas_w,
        canvas_h,
        canvas_w as f64 / 2.0,
        offset_x,
        canvas_h as f64 / 2.0,
        offset_y,
    )
}

/// Ключевой кадр позиции трансформации: время от начала клипа (секунды)
/// и смещение слоя в пикселях эталона 640×360 (как transform_x/transform_y).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TransformKey {
    pub time: f64,
    pub x: f64,
    pub y: f64,
    /// Ключевая прозрачность слоя (фаза 2 ключей): None — ключ
    /// прозрачность не задаёт (действует базовый opacity клипа).
    #[serde(default)]
    pub opacity: Option<f64>,
    /// Ключевой масштаб слоя (фаза 3 ключей): None — ключ масштаб не
    /// задаёт (действует базовый scale клипа).
    #[serde(default)]
    pub scale: Option<f64>,
    /// Ключевой поворот слоя в градусах (фаза 3 ключей): None — ключ
    /// поворот не задаёт (действует базовый rotation клипа).
    #[serde(default)]
    pub rotation: Option<f64>,
}

/// Эффективная позиция клипа в локальное время `local_time` от его начала:
/// без ключей — статичные transform_x/transform_y; с ключами — линейная
/// интерполяция между соседними, до первого и после последнего —
/// удержание крайнего значения.
pub fn transform_position_at(clip: &Clip, local_time: f64) -> (f64, f64) {
    if clip.transform_keys.is_empty() {
        return (clip.transform_x, clip.transform_y);
    }
    let mut keys: Vec<&TransformKey> = clip.transform_keys.iter().collect();
    keys.sort_by(|a, b| a.time.total_cmp(&b.time));
    let t = local_time.clamp(0.0, clip.duration.max(0.0));
    let first = keys[0];
    if t <= first.time {
        return (first.x, first.y);
    }
    for pair in keys.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if t <= b.time {
            let span = (b.time - a.time).max(1e-9);
            let fraction = ((t - a.time) / span).clamp(0.0, 1.0);
            return (a.x + (b.x - a.x) * fraction, a.y + (b.y - a.y) * fraction);
        }
    }
    let last = keys[keys.len() - 1];
    (last.x, last.y)
}

/// Линейная интерполяция значения ключа по выборке `pick`: без ключей
/// со значением — `fallback`, до первого/после последнего — удержание
/// крайнего значения. Общий движок фаз 1–3 ключей.
fn keyframed_value_at(
    clip: &Clip,
    local_time: f64,
    pick: impl Fn(&TransformKey) -> Option<f64>,
    fallback: f64,
) -> f64 {
    let mut keys: Vec<(f64, f64)> = clip
        .transform_keys
        .iter()
        .filter_map(|key| pick(key).map(|value| (key.time, value)))
        .collect();
    if keys.is_empty() {
        return fallback;
    }
    keys.sort_by(|a, b| a.0.total_cmp(&b.0));
    let t = local_time.clamp(0.0, clip.duration.max(0.0));
    if t <= keys[0].0 {
        return keys[0].1;
    }
    for pair in keys.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if t <= b.0 {
            let span = (b.0 - a.0).max(1e-9);
            let fraction = ((t - a.0) / span).clamp(0.0, 1.0);
            return a.1 + (b.1 - a.1) * fraction;
        }
    }
    keys[keys.len() - 1].1
}

/// Эффективная прозрачность клипа в локальное время: без ключей с
/// opacity — базовая; иначе линейная интерполяция между ключами с
/// opacity, до первого/после последнего — удержание крайнего.
pub fn opacity_at(clip: &Clip, local_time: f64) -> f64 {
    keyframed_value_at(clip, local_time, |key| key.opacity, clip.opacity).clamp(0.0, 1.0)
}

/// Эффективный масштаб клипа в локальное время (фаза 3 ключей): без
/// ключей с scale — базовый; кламп тот же, что у потребителей (0.05–4.0).
pub fn scale_at(clip: &Clip, local_time: f64) -> f64 {
    keyframed_value_at(clip, local_time, |key| key.scale, clip.scale).clamp(0.05, 4.0)
}

/// Эффективный поворот клипа в градусах в локальное время (фаза 3):
/// без ключей с rotation — базовый.
pub fn rotation_at(clip: &Clip, local_time: f64) -> f64 {
    keyframed_value_at(clip, local_time, |key| key.rotation, clip.rotation)
}

/// Добавить ключ позиции или заменить существующий в пределах 0.01 с;
/// список остаётся отсортированным по времени.
pub fn upsert_transform_key(keys: &mut Vec<TransformKey>, key: TransformKey) {
    if let Some(existing) = keys.iter_mut().find(|k| (k.time - key.time).abs() < 0.01) {
        *existing = key;
    } else {
        keys.push(key);
    }
    keys.sort_by(|a, b| a.time.total_cmp(&b.time));
}

pub fn remove_transform_key(keys: &mut Vec<TransformKey>, index: usize) {
    if index < keys.len() {
        keys.remove(index);
    }
}

/// Разрезать клип с ключами позиции на подклипы по границам ключей: каждый
/// подклип получает статичные позицию, прозрачность, масштаб и поворот
/// из середины своего интервала (экспортные графы оперируют статичными
/// значениями). Длинные интервалы между ключами со значениями
/// (прозрачность/масштаб/поворот) дополнительно дробятся на
/// подсегменты ≤0.5 с (не более 32 на интервал), чтобы линейный фейд не
/// превращался в константу по середине. Без ключей — исходный клип как
/// есть. У подклипов после первого transition_in снят, чтобы фейд на стыке
/// не повторялся на каждой границе ключа.
fn expand_transform_keyframe_clips(clip: &Clip) -> Vec<Clip> {
    if clip.transform_keys.is_empty() {
        return vec![clip.clone()];
    }
    let mut bounds: Vec<f64> = vec![0.0];
    for key in &clip.transform_keys {
        if key.time > 0.0 && key.time < clip.duration {
            bounds.push(key.time);
        }
    }
    bounds.push(clip.duration);
    // Дробление длинных интервалов между ключами со значениями (см. выше).
    let mut animated_times: Vec<f64> = clip
        .transform_keys
        .iter()
        .filter(|key| key.opacity.is_some() || key.scale.is_some() || key.rotation.is_some())
        .map(|key| key.time)
        .collect();
    animated_times.sort_by(|a, b| a.total_cmp(b));
    for pair in animated_times.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let span = b - a;
        if span <= 0.5 {
            continue;
        }
        let pieces = ((span / 0.5).ceil() as usize).min(32);
        for i in 1..pieces {
            bounds.push(a + span * i as f64 / pieces as f64);
        }
    }
    bounds.sort_by(|a, b| a.total_cmp(b));
    bounds.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    let mut out: Vec<Clip> = Vec::new();
    for window in bounds.windows(2) {
        let (t0, t1) = (window[0], window[1]);
        if t1 - t0 <= 1e-9 {
            continue;
        }
        let (x, y) = transform_position_at(clip, (t0 + t1) / 2.0);
        let sub_opacity = opacity_at(clip, (t0 + t1) / 2.0);
        let sub_scale = scale_at(clip, (t0 + t1) / 2.0);
        let sub_rotation = rotation_at(clip, (t0 + t1) / 2.0);
        let mut sub = clip.clone();
        if !out.is_empty() {
            sub.transition_in = false;
        }
        sub.start = clip.start + t0;
        sub.source_in = clip.source_in + t0 * clip.speed;
        sub.duration = t1 - t0;
        sub.transform_x = x;
        sub.transform_y = y;
        sub.opacity = sub_opacity;
        sub.scale = sub_scale;
        sub.rotation = sub_rotation;
        sub.transform_keys = Vec::new();
        out.push(sub);
    }
    if out.is_empty() {
        out.push(clip.clone());
    }
    out
}

/// Первый кадр статичного изображения, уменьшенный до 1280x720 (RGBA).
pub fn decode_still_image(
    path: &Path,
    src_width: u32,
    src_height: u32,
) -> Result<(Vec<u8>, u32, u32), String> {
    let (target_w, target_h) = still_image_target_size(src_width, src_height);
    let filter = format!("scale={target_w}:{target_h}:flags=lanczos,format=rgba");
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-loop", "1", "-i"])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .output()
        .map_err(|error| format!("не удалось запустить ffmpeg: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "ffmpeg: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let expected = target_w as usize * target_h as usize * 4;
    if output.stdout.len() != expected {
        return Err(format!(
            "декодировано неверное изображение: {} байт",
            output.stdout.len()
        ));
    }
    Ok((output.stdout, target_w, target_h))
}

pub fn probe(id: u64, path: PathBuf) -> Result<Media, String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_type,width,height,r_frame_rate",
            "-of",
            "json",
        ])
        .arg(&path)
        .output()
        .map_err(|error| format!("не удалось запустить ffprobe: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "ffprobe: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let data: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("не удалось разобрать метаданные: {error}"))?;
    parse_probe_json(id, &path, &data)
}

fn parse_f64_value(value: Option<&serde_json::Value>) -> Option<f64> {
    value
        .and_then(|value| {
            value
                .as_f64()
                .or_else(|| value.as_str().and_then(|text| text.parse::<f64>().ok()))
        })
        .filter(|value| value.is_finite() && *value > 0.0)
}

/// Разбор JSON ffprobe. Вложенные картинки (обложки mp3/M4A) не считаются
/// видеопотоком, размеры/FPS берутся из первого настоящего видео,
/// длительность при отсутствии format.duration — из потоков.
fn parse_probe_json(id: u64, path: &Path, data: &serde_json::Value) -> Result<Media, String> {
    let streams = data
        .get("streams")
        .and_then(|value| value.as_array())
        .ok_or("ffprobe не вернул потоки")?;
    let mut has_video = false;
    let mut has_audio = false;
    let mut width = 0;
    let mut height = 0;
    let mut fps = 0.0;
    let mut stream_duration = 0.0_f64;
    for stream in streams {
        if let Some(duration) = parse_f64_value(stream.get("duration")) {
            stream_duration = stream_duration.max(duration);
        }
        let attached_pic = stream
            .get("disposition")
            .and_then(|disposition| disposition.get("attached_pic"))
            .and_then(|value| value.as_i64())
            .unwrap_or(0)
            != 0;
        if attached_pic {
            continue;
        }
        match stream.get("codec_type").and_then(|value| value.as_str()) {
            Some("video") => {
                has_video = true;
                if width == 0 {
                    width = stream
                        .get("width")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0) as u32;
                    height = stream
                        .get("height")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0) as u32;
                    fps = stream
                        .get("r_frame_rate")
                        .and_then(|value| value.as_str())
                        .map(parse_rate)
                        .unwrap_or(0.0);
                    if fps <= 0.0 {
                        fps = stream
                            .get("avg_frame_rate")
                            .and_then(|value| value.as_str())
                            .map(parse_rate)
                            .unwrap_or(0.0);
                    }
                }
            }
            Some("audio") => has_audio = true,
            _ => {}
        }
    }
    let duration = parse_f64_value(data.get("format").and_then(|format| format.get("duration")))
        .unwrap_or(stream_duration);
    if duration <= 0.0 {
        return Err("не удалось определить длительность медиафайла".to_owned());
    }
    if !has_video && !has_audio {
        return Err("файл не содержит видео- или аудиопотока".to_owned());
    }
    let is_image = path_looks_like_image(path) && has_video && !has_audio;
    Ok(Media {
        id,
        path: path.to_path_buf(),
        duration,
        width,
        height,
        fps,
        has_video,
        has_audio,
        favorite: false,
        is_image,
    })
}

fn parse_rate(value: &str) -> f64 {
    let mut parts = value.split('/');
    let numerator = parts
        .next()
        .and_then(|part| part.parse::<f64>().ok())
        .unwrap_or(0.0);
    let denominator = parts
        .next()
        .and_then(|part| part.parse::<f64>().ok())
        .unwrap_or(1.0);
    if denominator == 0.0 {
        0.0
    } else {
        numerator / denominator
    }
}

pub fn start_frame_worker(
    requests: FrameRequestQueue,
    frames: SyncSender<Frame>,
    source_generation: Arc<AtomicU64>,
    timeline_generation: Arc<AtomicU64>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    thread::Builder::new()
        .name("kadrix-frame-seek".into())
        .spawn(move || {
            while let Some(request) = requests.take() {
                let active_generation = match request.target {
                    PreviewTarget::Source => source_generation.load(Ordering::Acquire),
                    PreviewTarget::Timeline => timeline_generation.load(Ordering::Acquire),
                };
                if request.generation != active_generation {
                    continue;
                }
                let decoded = if request.layers.is_empty() {
                    decode_frame_sized(&request.path, request.at, request.width, request.height)
                        .map(|mut rgba| {
                            if let Some(grade) = request.grade {
                                apply_grade(&mut rgba, grade);
                            }
                            rgba
                        })
                } else {
                    compose_preview_frame(
                        &request.layers,
                        request.width,
                        request.height,
                        request.use_vaapi,
                    )
                };
                let latest_generation = match request.target {
                    PreviewTarget::Source => source_generation.load(Ordering::Acquire),
                    PreviewTarget::Timeline => timeline_generation.load(Ordering::Acquire),
                };
                if request.generation != latest_generation {
                    continue;
                }
                let frame = match decoded {
                    Ok(rgba) => Frame {
                        target: request.target,
                        generation: request.generation,
                        rgba,
                        width: request.width,
                        height: request.height,
                        error: None,
                    },
                    Err(error) => Frame {
                        target: request.target,
                        generation: request.generation,
                        rgba: Vec::new(),
                        width: request.width,
                        height: request.height,
                        error: Some(error),
                    },
                };
                let _ = frames.try_send(frame);
                wake();
            }
        })
        .expect("failed to start preview worker");
}

pub const WAVEFORM_WIDTH: usize = 640;
pub const WAVEFORM_HEIGHT: usize = 96;

/// Корень кэша прокси: $XDG_CACHE_HOME/kadrix-studio/proxies, иначе
/// ~/.cache/kadrix-studio/proxies. Прокси никогда не пишутся рядом с
/// исходниками и не заменяют их.
pub fn proxy_cache_root() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(|| PathBuf::from(".cache"));
    base.join("kadrix-studio").join("proxies")
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// Детерминированный путь прокси для исходника внутри заданного корня кэша
/// (FNV-1a от строки пути; зависит только от пути, поэтому переживает
/// перезапуск и не требует хранения в проекте).
pub fn proxy_path_for_root(root: &Path, source: &Path) -> PathBuf {
    root.join(format!(
        "{:016x}.mp4",
        fnv1a64(source.to_string_lossy().as_bytes())
    ))
}

pub fn proxy_path(source: &Path) -> PathBuf {
    proxy_path_for_root(&proxy_cache_root(), source)
}

/// Путь для предпросмотра: готовый прокси, если прокси включены и файл
/// существует; иначе всегда оригинал (fallback без выдумывания файла).
pub fn effective_preview_path_in(asset: &Media, use_proxies: bool, proxy_root: &Path) -> PathBuf {
    if use_proxies && asset.has_video {
        let candidate = proxy_path_for_root(proxy_root, &asset.path);
        if candidate.is_file() {
            return candidate;
        }
    }
    asset.path.clone()
}

pub fn effective_preview_path(asset: &Media, use_proxies: bool) -> PathBuf {
    effective_preview_path_in(asset, use_proxies, &proxy_cache_root())
}

/// Генерация настоящего FFmpeg-прокси (854px по широкой стороне, H.264
/// ultrafast, звук копируется без перекодирования) во временный файл рядом
/// с назначением и публикацией rename только после успеха. Отмена убивает
/// процесс и удаляет только временный файл; исходник никогда не меняется.
/// Прогресс — из `-progress pipe:2` (out_time_ms / длительность источника).
pub fn generate_proxy(
    source: &Path,
    source_duration: f64,
    destination: &Path,
    cancel: &Arc<AtomicBool>,
    progress: &Arc<dyn Fn(f64) + Send + Sync>,
) -> Result<PathBuf, String> {
    let cancelled =
        || "Генерация прокси отменена; временный файл удалён, исходник не изменён.".to_owned();
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled());
    }
    if !source.is_file() {
        return Err(format!("исходный файл не найден: {}", source.display()));
    }
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("не удалось создать папку кэша прокси: {error}"))?;
    }
    let staged = destination.with_extension(format!("tmp-{}.mp4", std::process::id()));
    let _ = std::fs::remove_file(&staged);
    let source_arg = source.to_string_lossy().into_owned();
    let staged_arg = staged.to_string_lossy().into_owned();
    let args = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-progress",
        "pipe:2",
        "-y",
        "-i",
        source_arg.as_str(),
        "-map",
        "0:v:0",
        "-vf",
        "scale='min(854,iw)':-2",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-crf",
        "28",
        "-pix_fmt",
        "yuv420p",
        "-map",
        "0:a:0?",
        "-c:a",
        "copy",
        staged_arg.as_str(),
    ];
    let mut child = match Command::new("ffmpeg")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return Err(format!("не удалось запустить ffmpeg для прокси: {error}")),
    };
    let stderr_reader = {
        let progress = progress.clone();
        let mut stderr = child.stderr.take();
        thread::spawn(move || {
            let Some(stderr) = stderr.as_mut() else {
                return String::new();
            };
            let mut pending = String::new();
            let mut buffer = [0_u8; 4096];
            loop {
                match stderr.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        pending.push_str(&String::from_utf8_lossy(&buffer[..count]));
                        if let Some(last_nl) = pending.rfind('\n') {
                            for line in pending[..=last_nl].lines() {
                                if let Some(ms) = ffmpeg_progress_ms(line) {
                                    progress(export_progress_fraction(ms, source_duration));
                                }
                            }
                            pending.drain(..=last_nl);
                        }
                    }
                }
            }
            String::new()
        })
    };
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_reader.join();
            let _ = std::fs::remove_file(&staged);
            return Err(cancelled());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(80)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stderr_reader.join();
                let _ = std::fs::remove_file(&staged);
                return Err(format!("не удалось дождаться ffmpeg прокси: {error}"));
            }
        }
    };
    let _ = stderr_reader.join();
    if cancel.load(Ordering::Acquire) {
        let _ = std::fs::remove_file(&staged);
        return Err(cancelled());
    }
    if !status.success() {
        let _ = std::fs::remove_file(&staged);
        return Err(format!(
            "ffmpeg завершился с ошибкой при создании прокси для {}",
            source.display()
        ));
    }
    std::fs::rename(&staged, destination)
        .map_err(|error| format!("прокси создан, но не удалось поместить его в кэш: {error}"))?;
    Ok(destination.to_path_buf())
}

pub fn decode_waveform(path: &Path) -> Result<Vec<u8>, String> {
    let graph = format!("[0:a:0]showwavespic=s={WAVEFORM_WIDTH}x{WAVEFORM_HEIGHT}:colors=0x7ce3c2:scale=sqrt:draw=full,colorkey=black:0.05:0.0,format=rgba[wave]");
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(path)
        .args([
            "-filter_complex",
            &graph,
            "-map",
            "[wave]",
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .output()
        .map_err(|error| format!("не удалось запустить FFmpeg для звуковой волны: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "не удалось создать звуковую волну: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let expected = WAVEFORM_WIDTH * WAVEFORM_HEIGHT * 4;
    if output.stdout.len() != expected {
        return Err(format!(
            "FFmpeg вернул звуковую волну неверного размера: {} байт",
            output.stdout.len()
        ));
    }
    Ok(output.stdout)
}

pub fn decode_frame(path: &Path, at: f64) -> Result<Vec<u8>, String> {
    decode_frame_sized(path, at, FRAME_WIDTH as u32, FRAME_HEIGHT as u32)
}

pub fn decode_frame_sized(
    path: &Path,
    at: f64,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    let (width, height) = (width.max(2), height.max(2));
    let seek = format!("{:.3}", at.max(0.0));
    let filter = format!("scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,format=rgba");
    let mut head: Vec<&str> = vec!["-hide_banner", "-loglevel", "error"];
    if path_looks_like_image(path) {
        head.extend(["-loop", "1", "-framerate", "25"]);
    }
    head.extend(["-ss", &seek, "-i"]);
    let output = Command::new("ffmpeg")
        .args(&head)
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .output()
        .map_err(|error| format!("не удалось запустить ffmpeg: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "ffmpeg: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let expected = width as usize * height as usize * 4;
    if output.stdout.len() != expected {
        return Err(format!(
            "декодирован неверный размер кадра: {} байт",
            output.stdout.len()
        ));
    }
    Ok(output.stdout)
}

pub fn compose_preview_frame(
    layers: &[PreviewLayer],
    canvas_w: u32,
    canvas_h: u32,
    use_vaapi: bool,
) -> Result<Vec<u8>, String> {
    if layers.is_empty() {
        let mut black = vec![0; canvas_w as usize * canvas_h as usize * 4];
        for pixel in black.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        return Ok(black);
    }
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
    ];
    let vaapi_device = if use_vaapi {
        first_vaapi_render_node()
    } else {
        None
    };
    if let Some(device) = &vaapi_device {
        args.push("-hwaccel".into());
        args.push("vaapi".into());
        args.push("-hwaccel_device".into());
        args.push(device.to_string_lossy().into_owned());
        args.push("-hwaccel_output_format".into());
        args.push("vaapi".into());
    }
    let mut graph =
        format!("color=c=black:s={canvas_w}x{canvas_h}:r=24:d=1,format=rgba[preview_base0];");
    let mut output_label = "preview_base0".to_owned();
    let mut temp_files = TempFileCleanup(Vec::new());
    for (index, layer) in layers.iter().enumerate() {
        let input_id = index;
        if path_looks_like_image(&layer.path) {
            push_image_loop_args(&mut args);
        }
        args.push("-ss".into());
        args.push(format!("{:.4}", layer.source_at.max(0.0)));
        args.push("-i".into());
        args.push(layer.path.to_string_lossy().into_owned());

        let scale = scale_at(&layer.clip, layer.elapsed);
        let effective_rotation = rotation_at(&layer.clip, layer.elapsed);
        let scaled_width = ((canvas_w as f64 * scale / 2.0).round() as usize * 2).max(2);
        let scaled_height = ((canvas_h as f64 * scale / 2.0).round() as usize * 2).max(2);
        let (effective_x, effective_y) = transform_position_at(&layer.clip, layer.elapsed);
        let has_transform =
            effective_rotation.abs() > 0.01 || effective_x.abs() > 0.01 || effective_y.abs() > 0.01;
        let framing = if has_transform {
            let mode = if scale > 1.0 { "increase" } else { "decrease" };
            format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio={mode}")
        } else if scale > 1.0 {
            format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio=increase,crop={canvas_w}:{canvas_h}")
        } else {
            format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio=decrease,pad={canvas_w}:{canvas_h}:(ow-iw)/2:(oh-ih)/2:color=black@0")
        };
        let rotation = if has_transform {
            transform_block(
                canvas_w,
                canvas_h,
                effective_rotation,
                effective_x,
                effective_y,
            )
        } else {
            String::new()
        };
        let balance = format!(
            "colorbalance=rs={:.4}:gs={:.4}:bs={:.4}:rm={:.4}:gm={:.4}:bm={:.4}:rh={:.4}:gh={:.4}:bh={:.4}",
            layer.clip.lift[0], layer.clip.lift[1], layer.clip.lift[2], layer.clip.gamma[0], layer.clip.gamma[1], layer.clip.gamma[2], layer.clip.gain[0], layer.clip.gain[1], layer.clip.gain[2]
        );
        let curves = color_curves_filter(&layer.clip);
        let lut = clip_lut_chain(
            &layer.clip,
            &format!("pv{index}o"),
            &format!("pv{index}l"),
            &format!("pv{index}m"),
        );
        let mut alpha_scale =
            (layer.transition_gain * opacity_at(&layer.clip, layer.elapsed)).clamp(0.0, 1.0);
        let mut blend_filter = String::new();
        let mut overlay_x: i64 = 0;
        if let Some(blend) = layer.blend_out {
            let p = blend.progress.clamp(0.0, 1.0);
            match blend.kind {
                TransitionKind::DipBlack => {
                    let scale = (1.0 - (2.0 * p).min(1.0)).clamp(0.0, 1.0);
                    blend_filter.push_str(&format!(
                        ",lutrgb=r='val*{scale:.4}':g='val*{scale:.4}':b='val*{scale:.4}'"
                    ));
                }
                TransitionKind::DipWhite => {
                    let k = (2.0 * p).min(1.0);
                    blend_filter.push_str(&format!(
                        ",lutrgb=r='val+(255-val)*{k:.4}':g='val+(255-val)*{k:.4}':b='val+(255-val)*{k:.4}'"
                    ));
                }
                TransitionKind::SlideLeft => {
                    overlay_x = -((canvas_w as f64 * p).round() as i64);
                }
                TransitionKind::SlideRight => {
                    overlay_x = (canvas_w as f64 * p).round() as i64;
                }
                _ => {}
            }
        }
        if let Some(blend) = layer.blend_in {
            let p = blend.progress.clamp(0.0, 1.0);
            match blend.kind {
                TransitionKind::Crossfade => {
                    alpha_scale *= p;
                }
                TransitionKind::DipBlack => {
                    let scale = (2.0 * p - 1.0).clamp(0.0, 1.0);
                    if p < 0.5 {
                        alpha_scale = 0.0;
                    }
                    blend_filter.push_str(&format!(
                        ",lutrgb=r='val*{scale:.4}':g='val*{scale:.4}':b='val*{scale:.4}'"
                    ));
                }
                TransitionKind::DipWhite => {
                    let k = (1.0 - (2.0 * p - 1.0).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                    if p < 0.5 {
                        alpha_scale = 0.0;
                    }
                    blend_filter.push_str(&format!(
                        ",lutrgb=r='val+(255-val)*{k:.4}':g='val+(255-val)*{k:.4}':b='val+(255-val)*{k:.4}'"
                    ));
                }
                TransitionKind::WipeLeft => {
                    let bw = (canvas_w as f64 * p).round() as i64;
                    if bw < 2 {
                        alpha_scale = 0.0;
                    } else {
                        blend_filter.push_str(&format!(
                            ",crop=w={bw}:h={canvas_h}:x={}:y=0",
                            canvas_w as i64 - bw
                        ));
                        overlay_x = canvas_w as i64 - bw;
                    }
                }
                TransitionKind::WipeRight => {
                    let bw = (canvas_w as f64 * p).round() as i64;
                    if bw < 2 {
                        alpha_scale = 0.0;
                    } else {
                        blend_filter.push_str(&format!(",crop=w={bw}:h={canvas_h}:x=0:y=0"));
                        overlay_x = 0;
                    }
                }
                TransitionKind::SlideLeft => {
                    overlay_x = ((1.0 - p) * canvas_w as f64).round() as i64;
                }
                TransitionKind::SlideRight => {
                    overlay_x = -(((1.0 - p) * canvas_w as f64).round() as i64);
                }
            }
        }
        let transition_filter = if alpha_scale < 0.9999 {
            format!(",lutrgb=a='val*{alpha_scale:.4}'")
        } else {
            String::new()
        };
        let effect_filter = layer.clip.effect.ffmpeg_filter(layer.clip.effect_intensity);
        let title_filter = if layer.clip.title.trim().is_empty() {
            String::new()
        } else {
            let title_path = std::env::temp_dir().join(format!(
                "kadrix-preview-title-{}-{index}.txt",
                std::process::id()
            ));
            std::fs::write(&title_path, layer.clip.title.as_bytes())
                .map_err(|error| format!("не удалось создать файл титра предпросмотра: {error}"))?;
            temp_files.0.push(title_path.clone());
            let path = escape_filter_path(&title_path.to_string_lossy());
            title_chain(
                &path,
                &resolved_title_font_prefix(&layer.clip),
                &layer.clip,
                canvas_h,
                layer.elapsed,
                &layer.text_beats,
            )
        };
        let download = if vaapi_device.is_some() && !path_looks_like_image(&layer.path) {
            "hwdownload,format=nv12,"
        } else {
            ""
        };
        let layer_label = format!("preview_layer{index}");
        let composite_label = format!("preview_composite{index}");
        graph.push_str(&format!(
            "[{input_id}:v:0]{download}scale={canvas_w}:{canvas_h}:force_original_aspect_ratio=decrease,pad={canvas_w}:{canvas_h}:(ow-iw)/2:(oh-ih)/2,{framing}{rotation},setsar=1,eq=brightness={:.4}:contrast={:.4}:saturation={:.4},{balance}{curves}{lut}{effect_filter}{title_filter}{blend_filter},format=rgba{transition_filter},format=rgba[{layer_label}];[{output_label}][{layer_label}]overlay=x={overlay_x}:y=0:eof_action=pass:shortest=1:repeatlast=0,format=rgba[{composite_label}];",
            layer.clip.brightness, layer.clip.contrast, layer.clip.saturation
        ));
        output_label = composite_label;
    }
    args.extend([
        "-filter_complex".into(),
        graph,
        "-map".into(),
        format!("[{output_label}]"),
        "-frames:v".into(),
        "1".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgba".into(),
        "pipe:1".into(),
    ]);
    let output = Command::new("ffmpeg")
        .args(args)
        .output()
        .map_err(|error| {
            format!("не удалось запустить FFmpeg для композиции предпросмотра: {error}")
        })?;
    if !output.status.success() {
        return Err(format!(
            "FFmpeg предпросмотра: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let expected = canvas_w as usize * canvas_h as usize * 4;
    if output.stdout.len() != expected {
        return Err(format!(
            "неверный размер кадра композиции: {} байт",
            output.stdout.len()
        ));
    }
    Ok(output.stdout)
}

/// Кадр практически чёрный: выборочная средняя люминесценция RGB < 8/255.
/// Пустой или неверного размера буфер чёрным не считается (неизвестно).
pub fn frame_is_effectively_black(rgba: &[u8]) -> bool {
    if rgba.is_empty() || rgba.len() % 4 != 0 {
        return false;
    }
    let stride = 4 * 97;
    let mut sum = 0u64;
    let mut count = 0u64;
    let mut i = 0usize;
    while i + 2 < rgba.len() {
        sum += (rgba[i] as u64 * 299 + rgba[i + 1] as u64 * 587 + rgba[i + 2] as u64 * 114) / 1000;
        count += 1;
        i += stride;
    }
    count > 0 && sum / count < 8
}

pub fn start_playback_decoder(
    layers: Vec<PreviewLayer>,
    duration: f64,
    target: PreviewTarget,
    fps: f64,
    stopped: Arc<AtomicBool>,
    frames: SyncSender<Frame>,
    generation: u64,
    process_slot: Arc<Mutex<Option<Child>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    canvas_w: u32,
    canvas_h: u32,
    hold: Option<Arc<AtomicBool>>,
    use_vaapi: bool,
) -> Result<(), String> {
    thread::Builder::new().name("kadrix-video-playback".into()).spawn(move || {
        let duration = duration.max(0.05);
        let fps = if fps.is_finite() {
            fps.clamp(1.0, 60.0)
        } else {
            24.0
        };
        let mut args = vec!["-hide_banner".to_owned(), "-loglevel".into(), "error".into()];
        let vaapi_device = if use_vaapi {
            first_vaapi_render_node()
        } else {
            None
        };
        if let Some(device) = &vaapi_device {
            args.push("-hwaccel".into());
            args.push("vaapi".into());
            args.push("-hwaccel_device".into());
            args.push(device.to_string_lossy().into_owned());
            args.push("-hwaccel_output_format".into());
            args.push("vaapi".into());
        }
        let mut graph = format!("color=c=black:s={canvas_w}x{canvas_h}:r={fps:.3}:d={duration:.4},format=rgba[playback_base0];");
        let mut output_label = "playback_base0".to_owned();
        let mut prev_layer_label = String::new();
        let mut prev_output_label = String::new();
        let mut prev_blend_out: Option<LayerBlend> = None;
        let mut prev_track: Option<usize> = None;
        let mut temp_files = TempFileCleanup(Vec::new());
        for (index, layer) in layers.iter().enumerate() {
            let speed = layer.clip.speed.clamp(0.25, 4.0);
            if path_looks_like_image(&layer.path) {
                push_image_loop_args(&mut args);
            }
            args.push("-ss".into());
            args.push(format!("{:.4}", layer.source_at.max(0.0)));
            args.push("-readrate".into());
            args.push(format!("{speed:.4}"));
            args.push("-i".into());
            args.push(layer.path.to_string_lossy().into_owned());
            let effective_scale = scale_at(&layer.clip, layer.elapsed);
            let effective_rotation = rotation_at(&layer.clip, layer.elapsed);
            let scaled_width = ((canvas_w as f64 * effective_scale / 2.0).round() as usize * 2).max(2);
            let scaled_height = ((canvas_h as f64 * effective_scale / 2.0).round() as usize * 2).max(2);
            let scale = effective_scale;
            let (effective_x, effective_y) = transform_position_at(&layer.clip, layer.elapsed);
            let has_transform = effective_rotation.abs() > 0.01
                || effective_x.abs() > 0.01
                || effective_y.abs() > 0.01;
            let framing = if has_transform {
                let mode = if scale > 1.0 { "increase" } else { "decrease" };
                format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio={mode}")
            } else if scale > 1.0 {
                format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio=increase,crop={canvas_w}:{canvas_h}")
            } else {
                format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio=decrease,pad={canvas_w}:{canvas_h}:(ow-iw)/2:(oh-ih)/2:color=black@0")
            };
            let rotation = if has_transform {
                transform_block(
                    canvas_w,
                    canvas_h,
                    effective_rotation,
                    effective_x,
                    effective_y,
                )
            } else {
                String::new()
            };
            let balance = format!(
                "colorbalance=rs={:.4}:gs={:.4}:bs={:.4}:rm={:.4}:gm={:.4}:bm={:.4}:rh={:.4}:gh={:.4}:bh={:.4}",
                layer.clip.lift[0], layer.clip.lift[1], layer.clip.lift[2], layer.clip.gamma[0], layer.clip.gamma[1], layer.clip.gamma[2], layer.clip.gain[0], layer.clip.gain[1], layer.clip.gain[2]
            );
            let curves = color_curves_filter(&layer.clip);
            let lut = clip_lut_chain(
                &layer.clip,
                &format!("pb{index}o"),
                &format!("pb{index}l"),
                &format!("pb{index}m"),
            );
            let download = if vaapi_device.is_some() && !path_looks_like_image(&layer.path) {
                "hwdownload,format=nv12,"
            } else {
                ""
            };
            let paired_xfade = match (layer.blend_in, prev_blend_out) {
                (Some(blend_in), Some(blend_out)) => {
                    blend_in.kind == blend_out.kind
                        && prev_track == Some(layer.clip.track)
                        && blend_in.offset >= -0.001
                }
                _ => false,
            };
            let mut transition_filter = String::new();
            if let Some(blend) = layer.blend_in {
                if !paired_xfade {
                    transition_filter.push_str(&format!(
                        ",fade=t=in:st={:.4}:d={:.4}:alpha=1",
                        blend.offset,
                        blend.duration.max(0.01)
                    ));
                }
            } else if let Some(blend) = layer.blend_out {
                if blend.offset < -0.001 {
                    transition_filter.push_str(&format!(
                        ",fade=t=out:st={:.4}:d={:.4}:alpha=1",
                        blend.offset,
                        blend.duration.max(0.01)
                    ));
                }
            } else {
                if layer.fade_in > 0.0 && layer.elapsed < layer.fade_in {
                    transition_filter.push_str(&format!(",fade=t=in:st={:.4}:d={:.4}:alpha=1", -layer.elapsed, layer.fade_in));
                }
                if layer.fade_out > 0.0 {
                    transition_filter.push_str(&format!(",fade=t=out:st={:.4}:d={:.4}:alpha=1", layer.clip.duration - layer.fade_out - layer.elapsed, layer.fade_out));
                }
            }
            let effect_filter = layer.clip.effect.ffmpeg_filter(layer.clip.effect_intensity);
            let title_filter = if layer.clip.title.trim().is_empty() {
                String::new()
            } else {
                let title_path = unique_title_temp_path("kadrix-playback-title", index);
                if std::fs::write(&title_path, layer.clip.title.as_bytes()).is_err() { return; }
                temp_files.0.push(title_path.clone());
                let path = escape_filter_path(&title_path.to_string_lossy());
                title_chain(
                    &path,
                    &resolved_title_font_prefix(&layer.clip),
                    &layer.clip,
                    canvas_h,
                    layer.elapsed,
                    &layer.text_beats,
                )
            };
            let effective_opacity = opacity_at(&layer.clip, layer.elapsed);
            let opacity_filter = if effective_opacity < 0.999 {
                format!(
                    ",colorchannelmixer=aa={:.4}",
                    effective_opacity.clamp(0.0, 1.0)
                )
            } else {
                String::new()
            };
            let layer_label = format!("playback_layer{index}");
            let composite_label = format!("playback_composite{index}");
            graph.push_str(&format!(
                "[{}:v:0]{download}setpts=(PTS-STARTPTS)/{speed:.4},fps={fps:.3},scale={canvas_w}:{canvas_h}:force_original_aspect_ratio=decrease,pad={canvas_w}:{canvas_h}:(ow-iw)/2:(oh-ih)/2,{framing}{rotation},setsar=1,eq=brightness={:.4}:contrast={:.4}:saturation={:.4},{balance}{curves}{lut}{effect_filter}{title_filter},format=rgba{opacity_filter}{transition_filter},format=rgba[{layer_label}];",
                index, layer.clip.brightness, layer.clip.contrast, layer.clip.saturation
            ));
            if paired_xfade {
                let blend = layer.blend_in.expect("paired blend");
                graph.push_str(&format!(
                    "[{prev_layer_label}]format=yuva420p[playback_xa{index}];[{layer_label}]format=yuva420p[playback_xb{index}];[playback_xa{index}][playback_xb{index}]xfade=transition={}:duration={:.4}:offset={:.4},format=rgba[playback_xf{index}];[{prev_output_label}][playback_xf{index}]overlay=x=0:y=0:eof_action=pass:shortest=0:repeatlast=0,format=rgba[{composite_label}];",
                    blend.kind.ffmpeg_name(),
                    blend.duration.max(0.01),
                    blend.offset.max(0.0)
                ));
            } else {
                graph.push_str(&format!(
                    "[{output_label}][{layer_label}]overlay=x=0:y=0:eof_action=pass:shortest=0:repeatlast=0,format=rgba[{composite_label}];"
                ));
            }
            prev_layer_label = layer_label.clone();
            prev_output_label = output_label.clone();
            prev_blend_out = layer.blend_out;
            prev_track = Some(layer.clip.track);
            output_label = composite_label;
        }
        args.extend(["-filter_complex".into(), graph, "-map".into(), format!("[{output_label}]"), "-t".into(), format!("{duration:.4}"), "-pix_fmt".into(), "rgba".into(), "-f".into(), "rawvideo".into(), "pipe:1".into()]);
        let mut child = match Command::new("ffmpeg")
            .args(args)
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
        if let Some(hold) = &hold {
            while !hold.load(Ordering::Acquire) && !stopped.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            if stopped.load(Ordering::Acquire) {
                return;
            }
        }
        let mut rgba = vec![0_u8; canvas_w as usize * canvas_h as usize * 4];
        while !stopped.load(Ordering::Acquire) {
            match stdout.read_exact(&mut rgba) {
                Ok(()) => {
                    let _ = frames.try_send(Frame { target, generation, rgba: rgba.clone(), width: canvas_w, height: canvas_h, error: None });
                    wake();
                }
                Err(_) => break,
            }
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
        let mut rgb = [
            pixel[0] as f32 / 255.0,
            pixel[1] as f32 / 255.0,
            pixel[2] as f32 / 255.0,
        ];
        for value in &mut rgb {
            *value = ((*value - 0.5) * grade.contrast + 0.5 + grade.brightness).clamp(0.0, 1.0);
        }
        let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        for value in &mut rgb {
            *value = (luma + (*value - luma) * grade.saturation).clamp(0.0, 1.0);
        }
        let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        for channel in 0..3 {
            let shadows = 1.0 - luma;
            let highlights = luma;
            let midtones = (1.0 - (2.0 * luma - 1.0).abs()).max(0.0);
            rgb[channel] = (rgb[channel]
                + grade.lift[channel] * shadows
                + grade.gamma[channel] * midtones
                + grade.gain[channel] * highlights)
                .clamp(0.0, 1.0);
            pixel[channel] = (rgb[channel] * 255.0).round() as u8;
        }
    }
}

fn escape_filter_path(path: &str) -> String {
    path.replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace(':', "\\:")
        .replace(',', "\\,")
}

fn timeline_content_duration(
    clips: &[Clip],
    media: &[Media],
    video_tracks: usize,
    audio_tracks: usize,
) -> f64 {
    clips
        .iter()
        .filter(|clip| {
            media.iter().any(|asset| {
                (clip.track < video_tracks && asset.id == clip.media_id && asset.has_video)
                    || (clip.track >= video_tracks
                        && clip.track < video_tracks + audio_tracks
                        && asset.id == clip.media_id
                        && asset.has_audio)
            })
        })
        .map(Clip::end)
        .fold(0.0_f64, f64::max)
}

fn select_overlay_video_clips<'a>(
    clips: &'a [Clip],
    media: &[Media],
    video_tracks: usize,
    duration: f64,
    tracks: &[TrackControl],
) -> Vec<&'a Clip> {
    let mut overlays: Vec<&Clip> = clips
        .iter()
        .filter(|clip| {
            clip.track > 0
                && clip.track < video_tracks
                && clip.start < duration
                && video_track_visible(tracks, clip.track, video_tracks)
                && media
                    .iter()
                    .any(|asset| asset.id == clip.media_id && asset.has_video)
        })
        .collect();
    overlays.sort_by(|a, b| {
        a.track
            .cmp(&b.track)
            .then_with(|| a.start.total_cmp(&b.start))
    });
    overlays
}

#[cfg(test)]
mod tests {
    use super::{
        apply_grade, effective_preview_path_in, escape_filter_path, export_progress_fraction,
        ffmpeg_progress_ms, generate_proxy, normalize_track_controls, proxy_path_for_root,
        publish_export_file, select_overlay_video_clips, timeline_content_duration,
        track_audio_audible, video_track_visible, Clip, ColorGrade, EffectPreset, FrameRequest,
        FrameRequestQueue, Media, PreviewTarget, RenderProfile, TrackControl, FRAME_HEIGHT,
        FRAME_WIDTH,
    };
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn legacy_media_defaults_favorite_to_false() {
        let json = r#"{"id":1,"path":"clip.mp4","duration":2.0,"width":1920,"height":1080,"fps":24.0,"has_video":true,"has_audio":false}"#;
        let media: Media = serde_json::from_str(json).unwrap();
        assert!(!media.favorite);
    }

    #[test]
    fn neutral_grade_preserves_rgba_pixels() {
        let mut pixels = [27, 128, 244, 173, 10, 20, 30, 255];
        apply_grade(&mut pixels, ColorGrade::default());
        assert_eq!(pixels, [27, 128, 244, 173, 10, 20, 30, 255]);
    }

    #[test]
    fn frame_request_queue_coalesces_each_monitor_and_closes_cleanly() {
        let queue = FrameRequestQueue::new();
        let request = |target, at| FrameRequest {
            target,
            path: PathBuf::from("sample.mp4"),
            at,
            generation: at as u64,
            grade: None,
            layers: Vec::new(),
            width: FRAME_WIDTH as u32,
            height: FRAME_HEIGHT as u32,
            use_vaapi: false,
        };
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
        assert_eq!(
            escape_filter_path("/tmp/a:b,c\\d'e.txt"),
            "/tmp/a\\:b\\,c\\\\d\\'e.txt"
        );
    }

    #[test]
    fn clip_link_group_round_trips_through_json() {
        let mut clip = test_clip(3, 0, 0.0, 9);
        assert_eq!(clip.link_group, None);
        clip.link_group = Some(3);
        let json = serde_json::to_string(&clip).unwrap();
        assert!(json.contains("\"link_group\":3"));
        let reloaded: Clip = serde_json::from_str(&json).unwrap();
        assert_eq!(reloaded.link_group, Some(3));
        assert_eq!(reloaded.id, 3);
    }

    #[test]
    fn older_clip_shape_ignores_link_group_and_drops_it_on_resave() {
        // Симуляция формы Clip в сборке ДО link_group (только обязательные
        // поля без default). serde игнорирует незнакомое поле при чтении,
        // но при сохранении оно теряется: round-trip через старую версию
        // НЕ сохраняет связи — откат не является lossless.
        #[derive(serde::Serialize, serde::Deserialize)]
        struct LegacyClip {
            id: u64,
            media_id: u64,
            track: usize,
            start: f64,
            source_in: f64,
            duration: f64,
            volume: f64,
            scale: f64,
            brightness: f64,
            contrast: f64,
            saturation: f64,
            lift: [f64; 3],
            gamma: [f64; 3],
            gain: [f64; 3],
            title: String,
            title_size: u32,
        }
        let mut clip = test_clip(5, 0, 0.0, 9);
        clip.link_group = Some(5);
        let json = serde_json::to_string(&clip).unwrap();
        let legacy: LegacyClip = serde_json::from_str(&json).unwrap();
        assert_eq!((legacy.id, legacy.start, legacy.duration), (5, 0.0, 2.0));
        let resaved = serde_json::to_string(&legacy).unwrap();
        assert!(!resaved.contains("link_group"));
        let reloaded: Clip = serde_json::from_str(&resaved).unwrap();
        assert_eq!(reloaded.link_group, None);
        assert_eq!((reloaded.id, reloaded.duration), (5, 2.0));
    }

    #[test]
    fn frame_blackness_detects_black_frames() {
        let black = [0u8, 0, 0, 255].repeat(200 * 200);
        assert!(super::frame_is_effectively_black(&black));
        let white = [255u8, 255, 255, 255].repeat(200 * 200);
        assert!(!super::frame_is_effectively_black(&white));
        let dim = [12u8, 12, 12, 255].repeat(200 * 200);
        assert!(!super::frame_is_effectively_black(&dim));
        assert!(!super::frame_is_effectively_black(&[]));
        assert!(!super::frame_is_effectively_black(&[0, 0, 0]));
        let mut mixed = [0u8, 0, 0, 255].repeat(200 * 200);
        for px in mixed.chunks_exact_mut(4).skip(100 * 200) {
            px[0] = 255;
            px[1] = 255;
            px[2] = 255;
        }
        assert!(!super::frame_is_effectively_black(&mixed));
    }

    #[test]
    fn parse_loudnorm_report_reads_measured_values() {
        let stderr = "[Parsed_loudnorm_0 @ 0x123] \n{\n\t\"input_i\" : \"-23.45\",\n\t\"input_tp\" : \"-3.20\",\n\t\"input_lra\" : \"7.30\"\n}\n";
        let report = super::parse_loudnorm_report(stderr).unwrap();
        assert!((report.integrated_lufs + 23.45).abs() < 1e-9);
        assert!((report.true_peak_dbtp + 3.20).abs() < 1e-9);
        assert!((report.lra_lu - 7.30).abs() < 1e-9);
        assert!(super::parse_loudnorm_report("no json here").is_none());
        assert!(super::parse_loudnorm_report("{\"input_i\" : \"-inf\"}").is_none());
    }

    #[test]
    fn loudness_measurement_without_audio_is_an_error() {
        let error = super::measure_timeline_loudness(&[], &[], 1, 1, &[], 1.0).unwrap_err();
        assert!(error.contains("нет"), "{error}");
    }

    #[test]
    #[test]
    fn vaapi_probes_reject_bogus_device_and_usability_is_consistent() {
        let bogus = std::path::Path::new("/nonexistent/renderD9");
        assert!(!super::probe_vaapi_encode(bogus));
        assert!(!super::probe_vaapi_decode(bogus));
        // Без рендер-узла VA-API недоступен; с узлом — результат
        // пробы кешируется и стабилен в пределах сессии.
        if super::first_vaapi_render_node().is_none() {
            assert!(!super::vaapi_usable());
        }
        assert_eq!(super::vaapi_usable(), super::vaapi_usable());
        assert_eq!(super::vaapi_encode_available(), super::vaapi_usable());
    }

    #[test]
    fn export_video_encoder_args_switch_between_x264_and_vaapi() {
        let software = super::export_video_encoder_args(false, RenderProfile::Fast);
        assert_eq!(
            software,
            vec!["libx264", "-preset", "veryfast", "-crf", "22"]
        );
        let vaapi = super::export_video_encoder_args(true, RenderProfile::Fast);
        assert_eq!(vaapi, vec!["h264_vaapi", "-qp", "22"]);
        let vaapi_quality = super::export_video_encoder_args(true, RenderProfile::Quality);
        assert_eq!(vaapi_quality, vec!["h264_vaapi", "-qp", "18"]);
    }

    #[test]
    fn vaapi_detection_helpers_parse_output_and_scan_render_nodes() {
        assert!(super::encoders_output_mentions_h264_vaapi(
            " V..... h264_vaapi              VAAPI H.264 encoder\n"
        ));
        assert!(!super::encoders_output_mentions_h264_vaapi(
            " V..... libx264                 libx264 H.264 encoder\n"
        ));
        let dir = std::env::temp_dir().join(format!("nexora-vaapi-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(super::vaapi_render_node_in(&dir).is_none());
        std::fs::write(dir.join("card1"), "").unwrap();
        std::fs::write(dir.join("renderD129"), "").unwrap();
        std::fs::write(dir.join("renderD128"), "").unwrap();
        let found = super::vaapi_render_node_in(&dir).unwrap();
        assert!(found.ends_with("renderD128"), "{}", found.display());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ffmpeg_progress_parsing_and_fraction() {
        assert_eq!(ffmpeg_progress_ms("out_time_ms=1500000"), Some(1_500_000));
        assert_eq!(ffmpeg_progress_ms("  out_time_ms=42  "), Some(42));
        assert_eq!(ffmpeg_progress_ms("out_time_ms=N/A"), None);
        assert_eq!(ffmpeg_progress_ms("frame=42"), None);
        assert_eq!(ffmpeg_progress_ms("progress=end"), None);
        assert_eq!(export_progress_fraction(1_500_000, 3.0), 0.5);
        assert_eq!(export_progress_fraction(9_000_000, 3.0), 1.0);
        assert_eq!(export_progress_fraction(0, 3.0), 0.0);
        assert_eq!(export_progress_fraction(100, 0.0), 0.0);
        assert_eq!(export_progress_fraction(100, f64::NAN), 0.0);
    }

    fn test_clip(id: u64, track: usize, start: f64, media_id: u64) -> Clip {
        Clip {
            id,
            media_id,
            track,
            start,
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
            effect: EffectPreset::None,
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

    fn test_media(id: u64, has_video: bool) -> Media {
        Media {
            id,
            path: PathBuf::from(format!("sample-{id}.mp4")),
            duration: 8.0,
            width: 1920,
            height: 1080,
            fps: 30.0,
            has_video,
            has_audio: true,
            favorite: false,
            is_image: false,
        }
    }

    fn temp_export_test_dir() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "kadrix-export-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn legacy_clip_defaults_new_transition_fields() {
        let json = r#"{"id":1,"media_id":2,"track":0,"start":0.0,"source_in":0.0,"duration":2.0,"speed":1.0,"volume":1.0,"scale":1.0,"transform_x":0.0,"transform_y":0.0,"rotation":0.0,"brightness":0.0,"contrast":1.0,"saturation":1.0,"lift":[0.0,0.0,0.0],"gamma":[0.0,0.0,0.0],"gain":[0.0,0.0,0.0],"title":"","title_size":64}"#;
        let clip: Clip = serde_json::from_str(json).unwrap();
        assert!(!clip.transition_in);
        assert_eq!(clip.link_group, None);
        assert_eq!(clip.transition_duration, 0.5);
        assert_eq!(clip.effect, EffectPreset::None);
        assert_eq!(clip.effect_intensity, 1.0);
    }

    #[test]
    fn audio_transition_filter_applies_bounded_fades_and_ignores_invalid_durations() {
        let filter = super::audio_transition_gain_filter(4.0, 0.0, 0.5, 0.75);
        assert!(filter.contains("(0.0000+t)/0.5000"));
        assert!(filter.contains("(4.0000-0.0000-t)/0.7500"));
        assert!(filter.starts_with(",volume='max(0,"));
        assert_eq!(super::audio_transition_gain_filter(3.0, 0.0, 0.0, 0.0), "");
        assert_eq!(
            super::audio_transition_gain_filter(3.0, 0.0, f64::NAN, f64::INFINITY),
            ""
        );
    }

    #[test]
    fn effect_intensity_scales_filters_and_handles_invalid_values() {
        assert_eq!(EffectPreset::Monochrome.ffmpeg_filter(0.0), "");
        assert_eq!(EffectPreset::Monochrome.ffmpeg_filter(1.0), ",hue=s=0.000");
        assert_eq!(EffectPreset::Monochrome.ffmpeg_filter(f64::NAN), "");
        assert_eq!(EffectPreset::Monochrome.ffmpeg_filter(2.0), ",hue=s=0.000");
        assert_eq!(EffectPreset::Monochrome.ffmpeg_filter(0.5), ",hue=s=0.500");
    }

    #[test]
    fn export_profiles_trade_encode_time_for_compression_quality() {
        assert_eq!(RenderProfile::Fast.encoder_preset(), "veryfast");
        assert_eq!(RenderProfile::Fast.crf(), 22);
        assert_eq!(RenderProfile::Balanced.encoder_preset(), "medium");
        assert_eq!(RenderProfile::Balanced.crf(), 20);
        assert_eq!(RenderProfile::Quality.encoder_preset(), "slow");
        assert_eq!(RenderProfile::Quality.crf(), 18);
    }

    #[test]
    fn export_input_seek_splits_source_position() {
        use super::{export_input_seek, EXPORT_SEEK_MARGIN};
        assert_eq!(export_input_seek(0.0), (0.0, 0.0));
        assert_eq!(export_input_seek(1.5), (0.0, 1.5));
        assert_eq!(
            export_input_seek(EXPORT_SEEK_MARGIN),
            (0.0, EXPORT_SEEK_MARGIN)
        );
        assert_eq!(export_input_seek(25.0), (20.0, EXPORT_SEEK_MARGIN));
        assert_eq!(export_input_seek(-3.0), (0.0, 0.0));
        for source_in in [0.0, 2.5, 5.0, 5.01, 30.0, 3600.0] {
            let (seek, trim_start) = export_input_seek(source_in);
            assert!((seek + trim_start - source_in).abs() < 1e-9);
            assert!(trim_start <= EXPORT_SEEK_MARGIN);
        }
    }

    /// Диагностический benchmark экспорта: рендер 5-секундного клипа из
    /// конца 30-секундного файла против клипа с начала того же файла.
    /// Запуск: cargo test --release export_benchmark -- --ignored --nocapture
    #[test]
    #[ignore = "export benchmark requires ffmpeg; run with --ignored"]
    fn export_benchmark_trim_from_late_position() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let ffmpeg_ok = std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !ffmpeg_ok {
            eprintln!("::warning title=EXPORTBENCH::ffmpeg unavailable, skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("nexora-export-bench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source30.mp4");
        let generated = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=duration=30:size=1280x720:rate=30",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "23",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(generated.success(), "lavfi source generation failed");
        let media = vec![Media {
            id: 1,
            path: source.clone(),
            duration: 30.0,
            width: 1280,
            height: 720,
            fps: 30.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let make_clip = |source_in: f64| Clip {
            id: 1,
            media_id: 1,
            track: 0,
            start: 0.0,
            source_in,
            duration: 5.0,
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
            effect: EffectPreset::None,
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
        let render = |source_in: f64, name: &str| -> (f64, u64) {
            let destination = dir.join(name);
            let started = std::time::Instant::now();
            let result = super::render_mp4(
                &[make_clip(source_in)],
                &media,
                1280,
                720,
                30.0,
                1,
                0,
                &[],
                1.0,
                RenderProfile::Fast,
                false,
                &destination,
                Arc::new(Mutex::new(None)),
                Arc::new(AtomicBool::new(false)),
                Arc::new(|_: f64| {}),
            );
            let elapsed = started.elapsed().as_secs_f64();
            result.unwrap();
            let bytes = std::fs::metadata(&destination).unwrap().len();
            assert!(bytes > 10_000, "rendered file too small: {bytes}");
            (elapsed, bytes)
        };
        let (at_start, bytes_start) = render(0.0, "from_start.mp4");
        let (late, bytes_late) = render(25.0, "from_25s.mp4");
        eprintln!(
            "::warning title=EXPORTBENCH::from_start={at_start:.3}s bytes={bytes_start} trim_from_25s={late:.3}s bytes={bytes_late}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_staging_path_is_a_unique_mp4_sibling() {
        let destination = PathBuf::from("/tmp/final-render.mp4");
        let first = super::export_staging_path(&destination);
        let second = super::export_staging_path(&destination);
        assert_ne!(first, destination);
        assert_ne!(first, second);
        assert_eq!(first.parent(), destination.parent());
        assert_eq!(
            first.extension().and_then(|extension| extension.to_str()),
            Some("mp4")
        );
    }

    #[test]
    fn staging_reservation_never_reuses_or_truncates_an_existing_file() {
        let directory = temp_export_test_dir();
        std::fs::create_dir_all(&directory).unwrap();
        let destination = directory.join("final.mp4");
        let first = super::reserve_export_staging_file(&destination).unwrap();
        std::fs::write(&first, b"reserved by first job").unwrap();
        let second = super::reserve_export_staging_file(&destination).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"reserved by first job");
        assert!(second.is_file());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn failed_export_publication_preserves_existing_output() {
        let directory = temp_export_test_dir();
        std::fs::create_dir_all(&directory).unwrap();
        let destination = directory.join("final.mp4");
        let missing_stage = directory.join("missing.tmp.mp4");
        std::fs::write(&destination, b"previous export").unwrap();
        assert!(publish_export_file(&missing_stage, &destination).is_err());
        assert_eq!(std::fs::read(&destination).unwrap(), b"previous export");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn successful_export_publication_replaces_destination_atomically() {
        let directory = temp_export_test_dir();
        std::fs::create_dir_all(&directory).unwrap();
        let destination = directory.join("final.mp4");
        let staged = directory.join("staged.tmp.mp4");
        std::fs::write(&destination, b"previous export").unwrap();
        std::fs::write(&staged, b"new export").unwrap();
        publish_export_file(&staged, &destination).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"new export");
        assert!(!staged.exists());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn effect_presets_serialize_stably_and_have_safe_filters() {
        let effects = [
            EffectPreset::None,
            EffectPreset::Monochrome,
            EffectPreset::WarmFilm,
            EffectPreset::CoolTone,
            EffectPreset::Vintage,
            EffectPreset::Vignette,
            EffectPreset::Sharpen,
            EffectPreset::SoftFocus,
        ];
        for effect in effects {
            let json = serde_json::to_string(&effect).unwrap();
            let decoded: EffectPreset = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, effect);
            assert!(!effect.label().is_empty());
            assert!(!effect.ffmpeg_filter(0.7).contains(';'));
        }
    }

    #[test]
    fn empty_preview_composition_is_an_opaque_black_frame() {
        let rgba =
            super::compose_preview_frame(&[], FRAME_WIDTH as u32, FRAME_HEIGHT as u32, false)
                .unwrap();
        assert_eq!(rgba.len(), FRAME_WIDTH * FRAME_HEIGHT * 4);
        assert!(rgba.chunks_exact(4).all(|pixel| pixel == [0, 0, 0, 255]));
    }

    #[test]
    fn video_duration_includes_all_video_tracks_but_not_audio_clips() {
        let clips = [
            test_clip(1, 0, 0.0, 1),
            test_clip(2, 2, 6.0, 1),
            test_clip(3, 1, 20.0, 2),
        ];
        let media = [test_media(1, true), test_media(2, false)];
        assert_eq!(timeline_content_duration(&clips, &media, 3, 1), 8.0);
    }

    #[test]
    fn content_duration_includes_audio_only_tracks() {
        let clips = [
            test_clip(1, 0, 0.0, 1),
            test_clip(2, 2, 6.0, 2),
            test_clip(3, 3, 20.0, 2),
        ];
        let media = [test_media(1, true), test_media(2, false)];
        assert_eq!(timeline_content_duration(&clips, &media, 2, 2), 22.0);
    }

    #[test]
    fn probe_ignores_attached_picture_cover_art() {
        let data: serde_json::Value = serde_json::from_str(r#"{"format":{"duration":"184.2"},"streams":[{"codec_type":"audio","duration":"184.2"},{"codec_type":"video","width":500,"height":500,"r_frame_rate":"0/0","disposition":{"attached_pic":1}}]}"#).unwrap();
        let media = super::parse_probe_json(7, &PathBuf::from("song.mp3"), &data).unwrap();
        assert!(media.has_audio);
        assert!(!media.has_video);
        assert_eq!(media.width, 0);
        assert_eq!(media.height, 0);
        assert_eq!(media.duration, 184.2);
    }

    #[test]
    fn probe_falls_back_to_stream_duration_and_first_video_stream() {
        let data: serde_json::Value = serde_json::from_str(r#"{"streams":[{"codec_type":"video","width":1280,"height":720,"r_frame_rate":"0/0","avg_frame_rate":"25/1","duration":"12.5"},{"codec_type":"video","width":640,"height":360,"r_frame_rate":"30/1","duration":"12.5"},{"codec_type":"audio","duration":"12.4"}]}"#).unwrap();
        let media = super::parse_probe_json(3, &PathBuf::from("clip.mkv"), &data).unwrap();
        assert!(media.has_video && media.has_audio);
        assert_eq!((media.width, media.height), (1280, 720));
        assert_eq!(media.fps, 25.0);
        assert_eq!(media.duration, 12.5);
    }

    #[test]
    fn probe_rejects_missing_streams_and_zero_duration() {
        let no_streams: serde_json::Value =
            serde_json::from_str(r#"{"format":{"duration":"3.0"}}"#).unwrap();
        assert!(super::parse_probe_json(1, &PathBuf::from("x.mp4"), &no_streams).is_err());
        let zero_duration: serde_json::Value =
            serde_json::from_str(r#"{"streams":[{"codec_type":"audio","duration":"0"}]}"#).unwrap();
        assert!(super::parse_probe_json(1, &PathBuf::from("x.mp3"), &zero_duration).is_err());
    }

    #[test]
    fn probe_marks_still_images_but_not_cover_art() {
        let data: serde_json::Value = serde_json::from_str(r#"{"format":{"duration":"0.04"},"streams":[{"codec_type":"video","width":4000,"height":3000,"r_frame_rate":"25/1"}]}"#).unwrap();
        let media = super::parse_probe_json(9, &PathBuf::from("photo.PNG"), &data).unwrap();
        assert!(media.is_image);
        assert!(media.has_video && !media.has_audio);
        assert_eq!((media.width, media.height), (4000, 3000));
        let video = super::parse_probe_json(10, &PathBuf::from("clip.mp4"), &data).unwrap();
        assert!(!video.is_image);
        assert!(super::path_looks_like_image(&PathBuf::from("a.JPEG")));
        assert!(!super::path_looks_like_image(&PathBuf::from("a.mp4")));
    }

    #[test]
    fn still_image_target_size_fits_box_with_even_sides() {
        use super::still_image_target_size;
        assert_eq!(still_image_target_size(4000, 3000), (960, 720));
        assert_eq!(still_image_target_size(1920, 1080), (1280, 720));
        assert_eq!(still_image_target_size(640, 480), (960, 720));
        assert_eq!(still_image_target_size(0, 0), (1280, 720));
        assert_eq!(still_image_target_size(1000, 333), (1280, 426));
    }

    fn keyframed_test_clip() -> Clip {
        Clip {
            id: 1,
            media_id: 1,
            track: 0,
            start: 0.0,
            source_in: 0.0,
            duration: 4.0,
            speed: 1.0,
            volume: 1.0,
            opacity: 1.0,
            scale: 1.0,
            transform_x: 10.0,
            transform_y: 20.0,
            transform_keys: Vec::new(),
            rotation: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            effect: EffectPreset::None,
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
        }
    }

    #[test]
    fn transform_position_interpolates_keys_and_holds_ends() {
        let mut clip = keyframed_test_clip();
        assert_eq!(super::transform_position_at(&clip, 1.0), (10.0, 20.0));
        clip.transform_keys = vec![
            super::TransformKey {
                time: 1.0,
                x: 0.0,
                y: 0.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
            super::TransformKey {
                time: 3.0,
                x: 100.0,
                y: 50.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
        ];
        assert_eq!(super::transform_position_at(&clip, 0.0), (0.0, 0.0));
        assert_eq!(super::transform_position_at(&clip, 1.0), (0.0, 0.0));
        assert_eq!(super::transform_position_at(&clip, 2.0), (50.0, 25.0));
        assert_eq!(super::transform_position_at(&clip, 3.0), (100.0, 50.0));
        assert_eq!(super::transform_position_at(&clip, 99.0), (100.0, 50.0));
    }

    #[test]
    fn transform_key_upsert_sorts_replaces_and_removes() {
        let mut keys = Vec::new();
        super::upsert_transform_key(
            &mut keys,
            super::TransformKey {
                time: 2.0,
                x: 1.0,
                y: 2.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
        );
        super::upsert_transform_key(
            &mut keys,
            super::TransformKey {
                time: 0.5,
                x: 3.0,
                y: 4.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
        );
        assert_eq!(
            keys.iter().map(|key| key.time).collect::<Vec<_>>(),
            vec![0.5, 2.0]
        );
        super::upsert_transform_key(
            &mut keys,
            super::TransformKey {
                time: 2.005,
                x: 9.0,
                y: 9.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
        );
        assert_eq!(keys.len(), 2);
        assert_eq!((keys[1].x, keys[1].y), (9.0, 9.0));
        super::remove_transform_key(&mut keys, 0);
        assert_eq!(keys.len(), 1);
        super::remove_transform_key(&mut keys, 42);
        assert_eq!(keys.len(), 1);
    }

    #[test]
    fn expand_keyframed_clip_covers_range_with_midpoint_positions() {
        let mut clip = keyframed_test_clip();
        clip.start = 10.0;
        clip.source_in = 2.0;
        clip.speed = 2.0;
        clip.duration = 4.0;
        clip.transition_in = true;
        clip.transform_keys = vec![
            super::TransformKey {
                time: 0.0,
                x: -100.0,
                y: 0.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
            super::TransformKey {
                time: 2.0,
                x: 0.0,
                y: 10.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
            super::TransformKey {
                time: 4.0,
                x: 100.0,
                y: 20.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
        ];
        let subs = super::expand_transform_keyframe_clips(&clip);
        assert_eq!(subs.len(), 2);
        assert_eq!(
            (subs[0].start, subs[0].duration, subs[0].source_in),
            (10.0, 2.0, 2.0)
        );
        assert_eq!((subs[0].transform_x, subs[0].transform_y), (-50.0, 5.0));
        assert!(subs[0].transition_in);
        assert_eq!(
            (subs[1].start, subs[1].duration, subs[1].source_in),
            (12.0, 2.0, 6.0)
        );
        assert_eq!((subs[1].transform_x, subs[1].transform_y), (50.0, 15.0));
        assert!(!subs[1].transition_in);
        assert!(subs.iter().all(|sub| sub.transform_keys.is_empty()));
    }

    #[test]
    fn transform_offset_px_scales_from_reference_canvas() {
        use super::transform_offset_px;
        // Превью-канвас — эталон: значение проходит как есть.
        assert_eq!(transform_offset_px(-50.0, 640.0, 640.0), -50.0);
        assert_eq!(transform_offset_px(-50.0, 360.0, 360.0), -50.0);
        // Экспорт 1920x1080: те же относительные −50 px эталона.
        assert_eq!(transform_offset_px(-50.0, 1920.0, 640.0), -150.0);
        assert_eq!(transform_offset_px(-50.0, 1080.0, 360.0), -150.0);
        assert_eq!(transform_offset_px(0.0, 1920.0, 640.0), 0.0);
        assert_eq!(transform_offset_px(100.0, 640.0, 0.0), 0.0);
    }

    #[test]
    fn transform_window_covers_canvas_within_zoom_margin() {
        use super::transform_crop_origin;
        // Канвас превью 640x360, scale 1.25: слой 800x450, запас по X — 80 px.
        // Сдвиг −50 px целиком внутри запаса: окно покрыто слоем полностью.
        let (ox, oy) = transform_crop_origin(640.0, 360.0, 800.0, 450.0, -50.0, 0.0);
        assert_eq!((ox, oy), (770.0, 405.0));
        assert!(ox >= 640.0 && ox + 640.0 <= 640.0 + 800.0);
        assert!(oy >= 360.0 && oy + 360.0 <= 360.0 + 450.0);
        // Сдвиг больше запаса (старая процентная ошибка давала −320 px при
        // −50%): справа законно появляется пустота трансформации.
        let (ox_far, _) = transform_crop_origin(640.0, 360.0, 800.0, 450.0, -320.0, 0.0);
        assert!(ox_far + 640.0 > 640.0 + 800.0);
        // Без масштаба любой сдвиг открывает край ровно на величину сдвига.
        let (ox_plain, _) = transform_crop_origin(640.0, 360.0, 640.0, 360.0, -50.0, 0.0);
        assert_eq!(ox_plain + 640.0 - (640.0 + 640.0), 50.0);
    }

    #[test]
    fn effective_transitions_clamp_by_handles_and_neighbors() {
        let asset = Media {
            id: 7,
            path: PathBuf::from("clip.mp4"),
            duration: 20.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: true,
            favorite: false,
            is_image: false,
        };
        let make = |id: u64, start: f64, source_in: f64, duration: f64| {
            let mut clip = keyframed_test_clip();
            clip.id = id;
            clip.media_id = 7;
            clip.start = start;
            clip.source_in = source_in;
            clip.duration = duration;
            clip
        };
        let mut a = make(1, 0.0, 2.0, 4.0);
        a.set_transition(None);
        let mut b = make(2, 4.0, 0.0, 4.0);
        // Запасных кадров перед B нет (source_in = 0): переход не действует.
        b.set_transition(Some(super::ClipTransition {
            kind: super::TransitionKind::Crossfade,
            duration: 1.0,
        }));
        let mut c = make(3, 8.0, 3.0, 1.5);
        c.set_transition(Some(super::ClipTransition {
            kind: super::TransitionKind::DipBlack,
            duration: 2.0,
        }));
        let mut d = make(4, 9.5, 1.0, 1.0);
        d.set_transition(Some(super::ClipTransition {
            kind: super::TransitionKind::WipeLeft,
            duration: 2.0,
        }));
        let clips = vec![a, b, c, d];
        let effs = super::effective_transitions(&clips, &[asset], 1);
        assert_eq!(effs.len(), 2, "{effs:?}");
        assert_eq!(effs[0].right_id, 3);
        assert_eq!(effs[0].kind, super::TransitionKind::DipBlack);
        assert_eq!(effs[0].duration, 2.0);
        assert_eq!(effs[0].cut, 8.0);
        // Второй переход ужат соседним окном: у C осталось 0.5 с после
        // первого окна, поэтому half = 0.5 и длительность 1.0.
        assert_eq!(effs[1].right_id, 4);
        assert_eq!(effs[1].duration, 1.0);
        assert_eq!(effs[1].window(), (9.0, 10.0));
    }

    #[test]
    fn synthetic_transition_compose_shapes_and_export_xfade() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let dir =
            std::env::temp_dir().join(format!("nexora-synth-transitions-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gen = |name: &str, color: &str| {
            let path = dir.join(name);
            let status = std::process::Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("color=c={color}:s=640x360:r=25:d=4"),
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-crf",
                    "12",
                    "-pix_fmt",
                    "yuv420p",
                ])
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success(), "lavfi {name} generation failed");
            path
        };
        let red = gen("red.mp4", "red");
        let blue = gen("blue.mp4", "blue");
        let mut clip_a = keyframed_test_clip();
        clip_a.id = 1;
        clip_a.media_id = 1;
        clip_a.transform_x = 0.0;
        clip_a.transform_y = 0.0;
        clip_a.duration = 2.0;
        clip_a.source_in = 1.0;
        let mut clip_b = clip_a.clone();
        clip_b.id = 2;
        clip_b.media_id = 2;
        clip_b.start = 2.0;
        let make_layer =
            |path: &std::path::Path, clip: &Clip, source_at: f64| super::PreviewLayer {
                path: path.to_path_buf(),
                source_at,
                clip: clip.clone(),
                transition_gain: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                elapsed: 0.0,
                blend_in: None,
                blend_out: None,
                text_beats: Vec::new(),
            };
        let pixel = |frame: &[u8], x: usize, y: usize| {
            let i = (y * 640 + x) * 4;
            (frame[i], frame[i + 1], frame[i + 2], frame[i + 3])
        };
        // Смешивание в середине окна: фиолетовый центр.
        let mut layer_b = make_layer(&blue, &clip_b, 1.0);
        layer_b.blend_in = Some(super::LayerBlend {
            kind: super::TransitionKind::Crossfade,
            progress: 0.5,
            offset: 0.0,
            duration: 1.0,
        });
        let frame = super::compose_preview_frame(
            &[make_layer(&red, &clip_a, 1.0), layer_b],
            640,
            360,
            false,
        )
        .unwrap();
        let (r, g, b, _) = pixel(&frame, 320, 180);
        assert!(
            r > 80 && b > 80 && g < 70,
            "crossfade midpoint not mixed: r{r} g{g} b{b}"
        );
        // Вытеснение влево в середине: слева красный, справа синий.
        let mut layer_b = make_layer(&blue, &clip_b, 1.0);
        layer_b.blend_in = Some(super::LayerBlend {
            kind: super::TransitionKind::WipeLeft,
            progress: 0.5,
            offset: 0.0,
            duration: 1.0,
        });
        let frame = super::compose_preview_frame(
            &[make_layer(&red, &clip_a, 1.0), layer_b],
            640,
            360,
            false,
        )
        .unwrap();
        let (lr, lg, lb, _) = pixel(&frame, 100, 180);
        let (rr, rg, rb, _) = pixel(&frame, 540, 180);
        assert!(
            lr > 150 && lg < 100 && lb < 100,
            "wipeleft left should be red: r{lr} g{lg} b{lb}"
        );
        assert!(
            rb > 120 && rr < 100,
            "wipeleft right should be blue: r{rr} g{rg} b{rb}"
        );
        // Через чёрный на четверти окна: красный затемнён вдвое.
        let mut layer_a = make_layer(&red, &clip_a, 1.0);
        layer_a.blend_out = Some(super::LayerBlend {
            kind: super::TransitionKind::DipBlack,
            progress: 0.25,
            offset: 0.0,
            duration: 1.0,
        });
        let mut layer_b = make_layer(&blue, &clip_b, 1.0);
        layer_b.blend_in = Some(super::LayerBlend {
            kind: super::TransitionKind::DipBlack,
            progress: 0.25,
            offset: 0.0,
            duration: 1.0,
        });
        let frame = super::compose_preview_frame(&[layer_a, layer_b], 640, 360, false).unwrap();
        let (r, g, b, _) = pixel(&frame, 320, 180);
        assert!(
            r > 60 && r < 185 && g < 70 && b < 70,
            "dipblack quarter not halved: r{r} g{g} b{b}"
        );

        // Экспорт: те же стыки через настоящий xfade.
        let media = vec![
            Media {
                id: 1,
                path: red.clone(),
                duration: 4.0,
                width: 640,
                height: 360,
                fps: 25.0,
                has_video: true,
                has_audio: false,
                favorite: false,
                is_image: false,
            },
            Media {
                id: 2,
                path: blue.clone(),
                duration: 4.0,
                width: 640,
                height: 360,
                fps: 25.0,
                has_video: true,
                has_audio: false,
                favorite: false,
                is_image: false,
            },
        ];
        let tracks = vec![TrackControl::default(), TrackControl::default()];
        let render = |clips: &[Clip], dest: &std::path::Path| {
            super::render_mp4(
                clips,
                &media,
                640,
                360,
                25.0,
                1,
                1,
                &tracks,
                1.0,
                super::RenderProfile::Fast,
                false,
                dest,
                Arc::new(Mutex::new(None)),
                Arc::new(AtomicBool::new(false)),
                Arc::new(|_| {}),
            )
        };
        let mut export_b = clip_b.clone();
        export_b.set_transition(Some(super::ClipTransition {
            kind: super::TransitionKind::Crossfade,
            duration: 1.0,
        }));
        let out = dir.join("crossfade.mp4");
        let rendered = render(&[clip_a.clone(), export_b.clone()], &out);
        assert!(rendered.is_ok(), "{rendered:?}");
        let mid = super::decode_frame(&out, 2.0).unwrap();
        let (r, g, b, _) = pixel(&mid, 320, 180);
        assert!(
            r > 70 && b > 70 && g < 80,
            "export crossfade midpoint not mixed: r{r} g{g} b{b}"
        );
        let before = super::decode_frame(&out, 1.0).unwrap();
        let (r, g, b, _) = pixel(&before, 320, 180);
        assert!(
            r > 150 && b < 100,
            "export before cut should be red: r{r} b{b}"
        );
        let after = super::decode_frame(&out, 3.0).unwrap();
        let (r, g, b, _) = pixel(&after, 320, 180);
        assert!(
            b > 120 && r < 100,
            "export after cut should be blue: r{r} b{b}"
        );

        export_b.set_transition(Some(super::ClipTransition {
            kind: super::TransitionKind::WipeLeft,
            duration: 1.0,
        }));
        let wipe_out = dir.join("wipeleft.mp4");
        let rendered = render(&[clip_a, export_b], &wipe_out);
        assert!(rendered.is_ok(), "{rendered:?}");
        let mid = super::decode_frame(&wipe_out, 2.0).unwrap();
        let (lr, _, lb, _) = pixel(&mid, 100, 180);
        let (rr, _, rb, _) = pixel(&mid, 540, 180);
        assert!(
            lr > 150 && lb < 100,
            "export wipeleft left should be red: r{lr} b{lb}"
        );
        assert!(
            rb > 120 && rr < 100,
            "export wipeleft right should be blue: r{rr} b{rb}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn synthetic_preview_transform_keeps_full_frame() {
        let ffmpeg_ok = std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !ffmpeg_ok {
            eprintln!("ffmpeg unavailable, synthetic preview test skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("nexora-synth-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("red.mp4");
        let generated = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=1280x720:r=25:d=1",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "12",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(generated.success(), "lavfi red source generation failed");
        let make_clip = |transform_x: f64, scale: f64| Clip {
            id: 1,
            media_id: 1,
            track: 0,
            start: 0.0,
            source_in: 0.0,
            duration: 1.0,
            speed: 1.0,
            volume: 1.0,
            opacity: 1.0,
            scale,
            transform_x,
            transform_y: 0.0,
            transform_keys: Vec::new(),
            rotation: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            effect: EffectPreset::None,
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
        let layer = |clip: Clip| super::PreviewLayer {
            path: source.clone(),
            source_at: 0.0,
            clip,
            transition_gain: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            elapsed: 0.0,
            blend_in: None,
            blend_out: None,
            text_beats: Vec::new(),
        };
        let pixel = |frame: &[u8], x: usize, y: usize| {
            let i = (y * FRAME_WIDTH + x) * 4;
            (frame[i], frame[i + 1], frame[i + 2], frame[i + 3])
        };
        let assert_red = |frame: &[u8], x: usize, y: usize, ctx: &str| {
            let (r, g, b, a) = pixel(frame, x, y);
            assert!(
                a > 200 && r > 150 && g < 100 && b < 100,
                "{ctx}: pixel {x},{y} = r{r} g{g} b{b} a{a}"
            );
        };
        // Прямой декод источника: края кадра красные (сам источник исправен).
        let direct = super::decode_frame(&source, 0.0).unwrap();
        assert_red(&direct, 637, 180, "decode_frame right edge");
        // Регрессия скриншота: scale 1.25, X −50 px — весь кадр красный,
        // включая правый и нижний края (запас масштаба это покрывает).
        let frame = super::compose_preview_frame(
            &[layer(make_clip(-50.0, 1.25))],
            FRAME_WIDTH as u32,
            FRAME_HEIGHT as u32,
            false,
        )
        .unwrap();
        assert_eq!(frame.len(), FRAME_WIDTH * FRAME_HEIGHT * 4);
        for (x, y) in [(2, 180), (320, 180), (637, 180), (320, 2), (320, 357)] {
            assert_red(&frame, x, y, "transformed preview");
        }
        // Сдвиг за пределы запаса масштаба: справа пустота трансформации —
        // чёрный цвет, и тест её видит (контроль чувствительности проверки).
        let shifted = super::compose_preview_frame(
            &[layer(make_clip(-640.0, 1.25))],
            FRAME_WIDTH as u32,
            FRAME_HEIGHT as u32,
            false,
        )
        .unwrap();
        let (r, g, b, _) = pixel(&shifted, 637, 180);
        assert!(
            r < 40 && g < 40 && b < 40,
            "expected transform void at right edge, got r{r} g{g} b{b}"
        );
        assert_red(&shifted, 2, 180, "shifted preview left edge");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_matches_preview_grade_on_solid_source() {
        // Stage 5: превью таймлайна (compose_preview_frame) и экспорт
        // (render_mp4) применяют одни и те же ffmpeg-фильтры eq +
        // colorbalance — на сплошном источнике центральные пиксели обязаны
        // совпадать в пределах кодек-шумa, и коррекция обязана быть видна.
        let ffmpeg_ok = std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !ffmpeg_ok {
            eprintln!("ffmpeg unavailable, preview/export parity test skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("nexora-grade-parity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("steel.mp4");
        let generated = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x3366cc:s=640x360:r=25:d=2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "12",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(generated.success(), "lavfi source generation failed");
        let media = vec![super::Media {
            id: 1,
            path: source.clone(),
            duration: 2.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let clip = Clip {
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
            brightness: 0.12,
            contrast: 1.25,
            saturation: 0.45,
            effect: EffectPreset::None,
            effect_intensity: 0.0,
            lift: [0.04, -0.02, 0.0],
            gamma: [0.0, 0.03, 0.0],
            gain: [0.02, 0.0, -0.03],
            title: "Проверка".to_owned(),
            title_size: 64,
            text_style: None,
            curves: None,
            lut: None,
            transition_in: false,
            transition_kind: None,
            transition_duration: 0.0,
            link_group: None,
        };
        let destination = dir.join("graded.mp4");
        let rendered = super::render_mp4(
            std::slice::from_ref(&clip),
            &media,
            640,
            360,
            25.0,
            1,
            0,
            &[],
            1.0,
            super::RenderProfile::Fast,
            false,
            &destination,
            std::sync::Arc::new(std::sync::Mutex::new(None)),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            std::sync::Arc::new(|_: f64| {}),
        );
        assert!(rendered.is_ok(), "render_mp4 failed: {rendered:?}");
        let center = |frame: &[u8], w: usize, h: usize| {
            let i = ((h / 2) * w + w / 2) * 4;
            (frame[i], frame[i + 1], frame[i + 2])
        };
        let preview = super::compose_preview_frame(
            &[super::PreviewLayer {
                path: source.clone(),
                source_at: 0.5,
                clip: clip.clone(),
                transition_gain: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                elapsed: 0.0,
                blend_in: None,
                blend_out: None,
                text_beats: Vec::new(),
            }],
            FRAME_WIDTH as u32,
            FRAME_HEIGHT as u32,
            false,
        )
        .unwrap();
        let exported = super::decode_frame(&destination, 0.5).unwrap();
        let (pr, pg, pb) = center(&preview, FRAME_WIDTH, FRAME_HEIGHT);
        let (er, eg, eb) = center(&exported, 640, 360);
        let near = |a: u8, b: u8| a.abs_diff(b) <= 8;
        assert!(
            near(pr, er) && near(pg, eg) && near(pb, eb),
            "preview/export grade mismatch: preview=({pr},{pg},{pb}) export=({er},{eg},{eb})"
        );
        let mad: f64 = preview
            .iter()
            .zip(&exported)
            .map(|(a, b)| a.abs_diff(*b) as u64 as f64)
            .sum::<f64>()
            / preview.len().max(1) as f64;
        assert!(
            mad <= 10.0,
            "preview/export frame MAD too large (title included): {mad}"
        );
        let plain = super::decode_frame(&source, 0.5).unwrap();
        let (ur, ug, ub) = center(&plain, 640, 360);
        let drift: i32 = pr.abs_diff(ur) as i32 + pg.abs_diff(ug) as i32 + pb.abs_diff(ub) as i32;
        assert!(
            drift > 24,
            "grade had no visible effect in preview: preview=({pr},{pg},{pb}) plain=({ur},{ug},{ub})"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atempo_chain_covers_full_speed_range() {
        assert_eq!(super::atempo_chain(1.0), "atempo=1.0000");
        assert_eq!(super::atempo_chain(4.0), "atempo=2.0000,atempo=2.0000");
        assert_eq!(super::atempo_chain(0.25), "atempo=0.5000,atempo=0.5000");
        assert_eq!(super::atempo_chain(3.0), "atempo=2.0000,atempo=1.5000");
        // Произведение факторов цепочки равно запрошенной скорости.
        let product = |speed: f64| -> f64 {
            super::atempo_chain(speed)
                .split(',')
                .map(|part| part.trim_start_matches("atempo=").parse::<f64>().unwrap())
                .product()
        };
        for speed in [0.25, 0.4, 0.75, 1.3, 2.5, 4.0] {
            assert!((product(speed) - speed).abs() < 0.001, "speed={speed}");
        }
        assert_eq!(super::atempo_chain(0.0), "atempo=1.0000");
        assert_eq!(super::atempo_chain(f64::NAN), "atempo=1.0000");
    }

    #[test]
    fn title_fontsize_scales_with_canvas_height() {
        // Эталон 360p: как есть. 1080p: ×3 — относительный размер тот же.
        assert_eq!(super::title_fontsize_px(64, 360), 64);
        assert_eq!(super::title_fontsize_px(64, 1080), 192);
        assert_eq!(super::title_fontsize_px(64, 720), 128);
        assert_eq!(super::title_fontsize_px(5, 360), 12);
        assert_eq!(super::title_fontsize_px(999, 360), 180);
    }

    #[test]
    fn preview_canvas_size_fits_aspect_and_caps_at_project() {
        // Монитор 1920x1080, проект 1080p: полный размер проекта.
        assert_eq!(
            super::preview_canvas_size(1920, 1080, 1920, 1080),
            (1920, 1080)
        );
        // Маленький монитор: вписывание без превышения.
        assert_eq!(super::preview_canvas_size(1920, 1080, 960, 540), (960, 540));
        // Большой монитор не растягивает канвас сверх проекта.
        assert_eq!(
            super::preview_canvas_size(1280, 720, 3840, 2160),
            (1280, 720)
        );
        // Вертикальный проект 9:16 на горизонтальном мониторе: лимит по высоте.
        assert_eq!(
            super::preview_canvas_size(1080, 1920, 1920, 1080),
            (608, 1080)
        );
        // Нет монитора: коробка 640x360, пропорции проекта.
        assert_eq!(super::preview_canvas_size(1920, 1080, 0, 0), (640, 360));
        assert_eq!(super::preview_canvas_size(1080, 1920, 0, 0), (202, 360));
    }

    #[test]
    fn preview_playback_size_quality_factors() {
        let full = (1920, 1080);
        assert_eq!(super::preview_playback_size(full, "auto", false), full);
        assert_eq!(super::preview_playback_size(full, "auto", true), (960, 540));
        assert_eq!(super::preview_playback_size(full, "full", true), full);
        assert_eq!(
            super::preview_playback_size(full, "half", false),
            (960, 540)
        );
        assert_eq!(
            super::preview_playback_size(full, "quarter", true),
            (480, 270)
        );
    }

    #[test]
    fn transition_gain_is_equal_power_shaped() {
        let filter = super::audio_transition_gain_filter(2.0, 0.0, 0.5, 0.5);
        assert!(filter.contains("sin(1.5707963"), "filter: {filter}");
        assert_eq!(super::audio_transition_gain_filter(2.0, 0.0, 0.0, 0.0), "");
    }

    #[test]
    fn playback_audio_graph_chains_fades_and_limits() {
        use std::path::PathBuf;
        let media = vec![
            super::Media {
                id: 1,
                path: PathBuf::from("/tmp/parity-video.mp4"),
                duration: 10.0,
                width: 640,
                height: 360,
                fps: 25.0,
                has_video: true,
                has_audio: true,
                favorite: false,
                is_image: false,
            },
            super::Media {
                id: 2,
                path: PathBuf::from("/tmp/parity-audio.mp3"),
                duration: 10.0,
                width: 0,
                height: 0,
                fps: 0.0,
                has_video: false,
                has_audio: true,
                favorite: false,
                is_image: false,
            },
        ];
        let base = |id: u64, track: usize, start: f64, media_id: u64| Clip {
            id,
            media_id,
            track,
            start,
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
            effect: EffectPreset::None,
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
            transition_duration: 0.5,
            link_group: None,
        };
        // Предыдущий немой V1-клип: без него у входящего перехода
        // нет стыка, и фейд по правилам равен нулю.
        let mut previous = base(0, 0, 0.0, 1);
        previous.volume = 0.0;
        // Связанная пара на стыке: видео (id 1, V1) + аудио (id 2, A1),
        // у видео — входящий переход; второй клип идёт на скорости 4x.
        let mut video = base(1, 0, 2.0, 1);
        video.transition_in = true;
        // Centred-окно перехода требует handle до стыка у правого
        // видеоклипа (и у его аудио-партнёра ниже).
        video.source_in = 1.0;
        video.link_group = Some(7);
        let mut audio = base(2, 1, 2.0, 2);
        audio.link_group = Some(7);
        // Источник аудио-партнёра начинается до стыка: centred-окно
        // перехода у правого клипа требует входящего handle.
        audio.source_in = 1.0;
        let mut fast = base(3, 1, 4.0, 2);
        fast.speed = 4.0;
        let clips = vec![previous, video, audio, fast];
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        // Файлы не существуют: граф строится только для существующих путей,
        // поэтому проверяем фильтрацию, затем подменяем путь существующим.
        let (args, sources) = super::timeline_playback_audio_args(
            &clips, &media, &tracks, 1, 1.0, 0.0, 48000, 2, 6.0, None,
        );
        assert!(args.is_empty() && sources.is_empty());
        let media = vec![
            super::Media {
                path: PathBuf::from("Cargo.toml"),
                ..media[0].clone()
            },
            super::Media {
                path: PathBuf::from("Cargo.toml"),
                ..media[1].clone()
            },
        ];
        let (args, sources) = super::timeline_playback_audio_args(
            &clips, &media, &tracks, 1, 1.0, 0.0, 48000, 2, 6.0, None,
        );
        let joined = args.join(" ");
        // Связанная пара звучит один раз: видео-источник (id 1) исключён,
        // аудио-партнёр (id 2) — с фейдом перехода и задержкой 2 с.
        assert_eq!(
            sources.iter().map(|s| s.clip_id).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert!(joined.contains("sin(1.5707963"), "fade missing: {joined}");
        // Сегмент аудио-партнёра начинается на входящий handle (0.25 с)
        // раньше стыка: задержка 1.75 с, а не 2.0 с.
        assert!(
            joined.contains("adelay=1750|1750"),
            "delay missing: {joined}"
        );
        assert!(
            joined.contains("atempo=2.0000,atempo=2.0000"),
            "atempo chain missing: {joined}"
        );
        assert!(
            joined.contains("alimiter=limit=0.89"),
            "limiter missing: {joined}"
        );
    }

    #[test]
    fn ripple_delete_starts_shifts_and_never_overlaps() {
        // Обычный случай: дыра закрывается.
        assert_eq!(
            super::ripple_delete_starts(&[(0.0, 2.0), (4.0, 6.0)], 2.0, 4.0, false),
            vec![0.0, 2.0]
        );
        // Заблокированная дорожка не двигается вообще.
        assert_eq!(
            super::ripple_delete_starts(&[(0.0, 2.0), (4.0, 6.0)], 2.0, 4.0, true),
            vec![0.0, 4.0]
        );
        // Клип, наезжающий на правую границу, не сдвигается; следующий
        // упирается в его конец вместо перекрытия.
        assert_eq!(
            super::ripple_delete_starts(&[(0.0, 2.0), (3.0, 7.0), (8.0, 9.0)], 2.0, 4.0, false),
            vec![0.0, 3.0, 7.0]
        );
        // Клип ровно на границе сдвигается.
        assert_eq!(
            super::ripple_delete_starts(&[(4.0, 5.0)], 2.0, 4.0, false),
            vec![2.0]
        );
        // Клипы до диапазона не трогаются.
        assert_eq!(
            super::ripple_delete_starts(&[(0.0, 1.0), (1.0, 2.0), (5.0, 6.0)], 2.0, 4.0, false),
            vec![0.0, 1.0, 3.0]
        );
    }

    #[test]
    fn export_audio_format_forces_stereo_48000() {
        assert_eq!(
            super::EXPORT_STEREO_AUDIO,
            "aformat=sample_rates=48000:channel_layouts=stereo"
        );
    }

    #[test]
    fn track_control_visibility_and_audibility_matrix() {
        // tracks: V1, V2, A1, A2 — все нейтральные.
        let plain = vec![TrackControl::default(); 4];
        assert!(video_track_visible(&plain, 0, 2) && video_track_visible(&plain, 1, 2));
        assert!(track_audio_audible(&plain, 0, 2) && track_audio_audible(&plain, 2, 2));
        // Скрытие V2 не влияет на его звук и на V1.
        let mut hidden = plain.clone();
        hidden[1].hidden = true;
        assert!(!video_track_visible(&hidden, 1, 2));
        assert!(video_track_visible(&hidden, 0, 2));
        assert!(track_audio_audible(&hidden, 1, 2));
        // Video-solo: V2 скрывает V1 (но не выключает звук V1).
        let mut video_solo = plain.clone();
        video_solo[1].solo = true;
        assert!(!video_track_visible(&video_solo, 0, 2));
        assert!(video_track_visible(&video_solo, 1, 2));
        assert!(track_audio_audible(&video_solo, 0, 2));
        // Audio-solo на A1: слышна только A1; встроенный звук V1/V2 молчит.
        let mut audio_solo = plain.clone();
        audio_solo[2].solo = true;
        assert!(track_audio_audible(&audio_solo, 2, 2));
        assert!(!track_audio_audible(&audio_solo, 3, 2));
        assert!(!track_audio_audible(&audio_solo, 0, 2));
        // Mute всегда побеждает (даже против solo на той же дорожке).
        let mut muted_solo = plain.clone();
        muted_solo[2].solo = true;
        muted_solo[2].muted = true;
        assert!(!track_audio_audible(&muted_solo, 2, 2));
        // Отсутствующие записи — нейтральные настройки.
        assert!(video_track_visible(&[], 0, 1));
        assert!(track_audio_audible(&[], 5, 1));
        // Нормализация: паддинг и обрезка без изменения сохранённых флагов.
        let padded = normalize_track_controls(
            vec![TrackControl {
                locked: true,
                ..Default::default()
            }],
            3,
        );
        assert_eq!(padded.len(), 3);
        assert!(padded[0].locked && !padded[1].locked && !padded[2].muted);
        let trimmed = normalize_track_controls(vec![TrackControl::default(); 5], 2);
        assert_eq!(trimmed.len(), 2);
        // Сериализация/старые формы: отсутствующие поля = false.
        let decoded: TrackControl = serde_json::from_str("{}").unwrap();
        assert_eq!(decoded, TrackControl::default());
    }

    #[test]
    fn audible_volume_multiplies_clip_track_and_master() {
        use super::audible_volume;
        let mut clip = test_clip(1, 1, 0.0, 7);
        clip.volume = 0.5;
        let tracks = vec![
            TrackControl::default(),
            TrackControl {
                volume: 0.8,
                ..Default::default()
            },
        ];
        assert!((audible_volume(&clip, &tracks, 1.5) - 0.6).abs() < 1e-12);
        assert_eq!(audible_volume(&clip, &[], 1.0), 0.5);
        assert_eq!(TrackControl::default().volume, 1.0);
        let decoded: TrackControl = serde_json::from_str("{}").unwrap();
        assert_eq!(decoded.volume, 1.0);
    }

    #[test]
    fn proxy_path_is_deterministic_in_cache_root_and_falls_back_to_original() {
        let base = temp_export_test_dir();
        let root = base.join("proxies");
        let source = PathBuf::from("/media/original/clip one.mp4");
        let first = proxy_path_for_root(&root, &source);
        let second = proxy_path_for_root(&root, &source);
        assert_eq!(first, second);
        assert_eq!(first.parent(), Some(root.as_path()));
        assert_ne!(
            first,
            proxy_path_for_root(&root, &PathBuf::from("/media/original/other.mp4"))
        );
        let asset = Media {
            id: 3,
            path: source.clone(),
            duration: 10.0,
            width: 1920,
            height: 1080,
            fps: 25.0,
            has_video: true,
            has_audio: true,
            favorite: false,
            is_image: false,
        };
        // Прокси ещё нет — fallback на оригинал, даже при включённом тогле.
        assert_eq!(effective_preview_path_in(&asset, true, &root), source);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&first, b"proxy").unwrap();
        assert_eq!(effective_preview_path_in(&asset, true, &root), first);
        // Тогл выключен — всегда оригинал.
        assert_eq!(effective_preview_path_in(&asset, false, &root), source);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cancelled_proxy_generation_preserves_source_and_leaves_no_files() {
        let directory = temp_export_test_dir();
        std::fs::create_dir_all(&directory).unwrap();
        let source = directory.join("original.mp4");
        std::fs::write(&source, b"original bytes").unwrap();
        let destination = directory.join("cache").join("proxy.mp4");
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let progress: std::sync::Arc<dyn Fn(f64) + Send + Sync> = std::sync::Arc::new(|_| {});
        let result = generate_proxy(&source, 10.0, &destination, &cancel, &progress);
        let error = result.expect_err("предварительно отменённая генерация должна отказать");
        assert!(error.contains("отменена"), "{error}");
        assert!(!destination.exists());
        assert_eq!(std::fs::read(&source).unwrap(), b"original bytes");
        let cache_entries = std::fs::read_dir(destination.parent().unwrap())
            .map(|entries| entries.count())
            .unwrap_or(0);
        assert_eq!(
            cache_entries, 0,
            "после отмены не должно остаться временных файлов"
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn overlay_clips_are_sorted_by_track_then_time_and_invalid_tracks_are_skipped() {
        let clips = [
            test_clip(1, 2, 4.0, 1),
            test_clip(2, 1, 5.0, 1),
            test_clip(3, 1, 1.0, 1),
            test_clip(4, 3, 0.0, 1),
            test_clip(5, 1, 0.0, 2),
        ];
        let media = [test_media(1, true), test_media(2, false)];
        let overlays = select_overlay_video_clips(&clips, &media, 3, 10.0, &[]);
        assert_eq!(
            overlays.iter().map(|clip| clip.id).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
    }

    #[test]
    fn gain_db_roundtrip_and_edges() {
        assert_eq!(super::gain_to_db(0.0), super::DB_SLIDER_MIN);
        assert_eq!(super::db_to_gain(super::DB_SLIDER_MIN), 0.0);
        assert!((super::gain_to_db(1.0)).abs() < 1e-9);
        assert!((super::db_to_gain(0.0) - 1.0).abs() < 1e-9);
        assert!((super::gain_to_db(2.0) - 6.0206).abs() < 0.001);
        assert!((super::gain_to_db(0.5) + 6.0206).abs() < 0.001);
        for gain in [0.01, 0.25, 0.5, 1.0, 1.5, 2.0, 3.5] {
            let back = super::db_to_gain(super::gain_to_db(gain));
            assert!((back - gain).abs() < 1e-6, "gain {gain} -> {back}");
        }
        // Верх шкалы: +12 дБ, дальше кламп.
        assert!((super::db_to_gain(super::DB_SLIDER_MAX) - 3.9811).abs() < 0.001);
        assert_eq!(super::gain_to_db(100.0), super::DB_SLIDER_MAX);
    }

    #[test]
    fn gain_db_format_strings() {
        assert_eq!(super::format_db(0.0), "-inf dB");
        assert_eq!(super::format_db(1.0), "+0.0 dB");
        assert_eq!(super::format_db(0.5), "-6.0 dB");
        assert_eq!(super::format_db(2.0), "+6.0 dB");
        assert_eq!(super::format_gain_db(0.5), "\u{00d7}0.50 (-6.0 dB)");
        assert_eq!(super::format_gain_db(0.0), "\u{00d7}0.00 (-inf dB)");
    }

    #[test]
    fn text_style_legacy_default_and_partial_roundtrip() {
        let json = r#"{"id":1,"media_id":2,"track":0,"start":0.0,"source_in":0.0,"duration":2.0,"speed":1.0,"volume":1.0,"scale":1.0,"transform_x":0.0,"transform_y":0.0,"rotation":0.0,"brightness":0.0,"contrast":1.0,"saturation":1.0,"lift":[0.0,0.0,0.0],"gamma":[0.0,0.0,0.0],"gain":[0.0,0.0,0.0],"title":"Привет","title_size":64}"#;
        let clip: Clip = serde_json::from_str(json).unwrap();
        assert_eq!(clip.text_style, None);
        let style = clip.resolved_text_style();
        assert!(style.box_enabled);
        assert_eq!(style.color, [255, 255, 255]);
        assert!((style.box_alpha - 0.45).abs() < 1e-6);
        assert!((style.y_pos - 0.78).abs() < 1e-6);
        assert_eq!(style.align, super::TextAlign::Center);
        assert_eq!(style.depth_layers, 0);
        assert!(!style.beat_sync);
        // Частичный JSON стиля: отсутствующие поля — дефолты.
        let partial: super::TextStyle = serde_json::from_str(r#"{"depth_layers":3}"#).unwrap();
        assert_eq!(partial.depth_layers, 3);
        assert!(partial.box_enabled);
        assert!((partial.y_pos - 0.78).abs() < 1e-6);
        assert!((partial.anim_duration - 0.5).abs() < 1e-6);
    }

    #[test]
    fn title_chain_builds_layers_anims_and_beat_pulse() {
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.title = "Текст".to_owned();
        clip.duration = 4.0;
        // Прежний вид: один drawtext с подложкой, без выражений.
        let plain = super::title_chain("t.txt", "", &clip, 360, 0.0, &[]);
        assert_eq!(plain.matches(",drawtext=").count(), 1);
        assert!(plain.contains("box=1"));
        assert!(!plain.contains("alpha="));
        // Полный стиль: тень + 3 слоя глубины + основной с обводкой,
        // pop-анимация, fade на выходе, периодический пульс по битам.
        let mut style = super::TextStyle::default();
        style.depth_layers = 3;
        style.shadow = true;
        style.outline_width = 2.0;
        style.in_anim = super::TextInAnim::Pop;
        style.out_anim = super::TextOutAnim::Fade;
        style.beat_sync = true;
        clip.text_style = Some(style);
        let beats = vec![0.5, 1.0, 1.5, 2.0];
        let chain = super::title_chain("t.txt", "", &clip, 720, 0.0, &beats);
        assert_eq!(chain.matches(",drawtext=").count(), 5, "{chain}");
        assert!(chain.contains("borderw=4.0"), "{chain}");
        assert!(chain.contains("pow("), "pop easing missing: {chain}");
        assert!(
            chain.contains("mod("),
            "periodic beat pulse missing: {chain}"
        );
        assert!(chain.contains(":alpha='"), "fade alpha missing: {chain}");
        // Без битов пульс вырождается в обычную цепочку без модификаторов размера с запятыми.
        let no_beats = super::title_chain("t.txt", "", &clip, 720, 0.0, &[]);
        assert!(!no_beats.contains("mod("), "{no_beats}");
    }

    #[test]
    fn beat_pulse_expr_shapes_and_tempo() {
        assert!(super::beat_pulse_expr(&[], "t").is_none());
        let regular = super::beat_pulse_expr(&[0.5, 1.0, 1.5, 2.0], "t").unwrap();
        assert!(regular.contains("mod("), "{regular}");
        let irregular = super::beat_pulse_expr(&[0.1, 0.9, 2.3], "t").unwrap();
        assert!(irregular.contains("if(lt(t,"), "{irregular}");
        let bpm = super::beat_tempo_bpm(&[0.0, 0.5, 1.0, 1.5]).unwrap();
        assert!((bpm - 120.0).abs() < 1e-9);
        assert!(super::beat_tempo_bpm(&[1.0]).is_none());
    }

    #[test]
    fn detect_beats_finds_pulse_train_and_silence_is_empty() {
        use std::path::PathBuf;
        let dir = std::env::temp_dir().join(format!("nexora-beats-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let pulses = dir.join("pulses.wav");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "aevalsrc=exprs='0.9*sin(2*PI*180*t)*between(mod(t,0.5),0,0.05)':d=4:s=8000:c=mono",
                &pulses.to_string_lossy(),
            ])
            .status();
        let Ok(status) = status else {
            eprintln!("::warning title=BEATTEST::ffmpeg unavailable, skipped");
            return;
        };
        if !status.success() {
            eprintln!("::warning title=BEATTEST::pulse generation failed, skipped");
            return;
        }
        let beats = super::detect_beats(&pulses, 0.0, 4.0);
        assert!(beats.len() >= 6, "expected >=6 beats, got {beats:?}");
        let bpm = super::beat_tempo_bpm(&beats).expect("tempo from beats");
        assert!((bpm - 120.0).abs() <= 15.0, "tempo {bpm}, beats {beats:?}");
        let silence = dir.join("silence.wav");
        let _ = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "aevalsrc=exprs='0':d=2:s=8000:c=mono",
                &silence.to_string_lossy(),
            ])
            .status();
        assert!(super::detect_beats(&silence, 0.0, 2.0).is_empty());
        let _ = std::fs::remove_file(&pulses);
        let _ = std::fs::remove_file(&silence);
        let missing = PathBuf::from("/tmp/nexora-no-such-audio-file.wav");
        assert!(super::detect_beats(&missing, 0.0, 2.0).is_empty());
    }

    #[test]
    fn synthetic_styled_title_export_renders_text_shadow_and_depth() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let dir = std::env::temp_dir().join(format!("nexora-synth-title-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let red = dir.join("red.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0xFF0000:s=640x360:r=25:d=2",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                &red.to_string_lossy(),
            ])
            .status();
        let Ok(status) = status else {
            eprintln!("::warning title=TITLETEST::ffmpeg unavailable, skipped");
            return;
        };
        assert!(status.success(), "lavfi red generation failed");
        let media = vec![super::Media {
            id: 1,
            path: red.clone(),
            duration: 2.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.duration = 2.0;
        clip.title = "ТЕСТ".to_owned();
        let mut style = super::TextStyle::default();
        style.color = [255, 220, 0];
        style.box_enabled = false;
        style.shadow = true;
        style.shadow_alpha = 0.6;
        style.depth_layers = 3;
        clip.text_style = Some(style);
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        let out = dir.join("styled.mp4");
        let rendered = super::render_mp4(
            &[clip],
            &media,
            640,
            360,
            25.0,
            1,
            1,
            &tracks,
            1.0,
            super::RenderProfile::Fast,
            false,
            &out,
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(rendered.is_ok(), "render failed: {rendered:?}");
        let frame = super::decode_frame(&out, 1.0).unwrap();
        let mut yellow = 0_usize;
        let mut dark_red = 0_usize;
        for pixel in frame.chunks_exact(4) {
            let (r, g, b) = (pixel[0], pixel[1], pixel[2]);
            if r > 150 && g > 120 && b < 130 {
                yellow += 1;
            }
            // Тень/глубина поверх красного фона затемняют его.
            if (50..200).contains(&r) && g < 60 && b < 60 {
                dark_red += 1;
            }
        }
        assert!(yellow > 100, "yellow text pixels missing: {yellow}");
        assert!(
            dark_red > 20,
            "shadow/depth shading pixels missing: {dark_red}"
        );
    }

    #[test]
    fn pan_gains_constant_power_and_filter_shapes() {
        let (left, right) = super::pan_gains(0.0);
        assert!((left - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9);
        assert!((right - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9);
        assert_eq!(super::pan_gains(-1.0), (1.0, 0.0));
        let (left, right) = super::pan_gains(1.0);
        assert!(left.abs() < 1e-9 && (right - 1.0).abs() < 1e-9);
        for pan in [-0.8, -0.3, 0.25, 0.9] {
            let (l, r) = super::pan_gains(pan);
            assert!((l * l + r * r - 1.0).abs() < 1e-9, "pan {pan} power drift");
        }
        assert_eq!(super::pan_gains(5.0), super::pan_gains(1.0));
        assert_eq!(super::pan_filter(0.5, false), "");
        assert_eq!(
            super::pan_filter(0.0, true),
            ",pan=stereo|FL=0.7071*FL|FR=0.7071*FR"
        );
        assert_eq!(super::format_pan(0.0), "C");
        assert_eq!(super::format_pan(-0.5), "L0.5");
        assert_eq!(super::format_pan(0.3), "R0.3");
    }

    #[test]
    fn playback_audio_graph_applies_track_pan() {
        use std::path::PathBuf;
        let media = vec![super::Media {
            id: 2,
            path: PathBuf::from("Cargo.toml"),
            duration: 10.0,
            width: 0,
            height: 0,
            fps: 0.0,
            has_video: false,
            has_audio: true,
            favorite: false,
            is_image: false,
        }];
        let mut clip = test_clip(2, 1, 0.0, 2);
        clip.duration = 2.0;
        let mut panned = super::TrackControl::default();
        panned.pan = 1.0;
        let tracks = vec![super::TrackControl::default(), panned];
        let (args, _) = super::timeline_playback_audio_args(
            &[clip.clone()],
            &media,
            &tracks,
            1,
            1.0,
            0.0,
            48000,
            2,
            4.0,
            None,
        );
        let joined = args.join(" ");
        assert!(
            joined.contains("pan=stereo|FL=0.0000*FL|FR=1.0000*FR"),
            "full-right pan missing: {joined}"
        );
        let (args, _) = super::timeline_playback_audio_args(
            &[clip],
            &media,
            &tracks,
            1,
            1.0,
            0.0,
            48000,
            1,
            4.0,
            None,
        );
        assert!(
            !args.join(" ").contains("pan=stereo"),
            "mono output must skip pan filter"
        );
    }

    #[test]
    fn playback_audio_graph_builds_track_taps() {
        use std::path::PathBuf;
        let media = vec![super::Media {
            id: 2,
            path: PathBuf::from("Cargo.toml"),
            duration: 10.0,
            width: 0,
            height: 0,
            fps: 0.0,
            has_video: false,
            has_audio: true,
            favorite: false,
            is_image: false,
        }];
        // Два клипа на разных аудиодорожках (1 и 2 при video_tracks=1).
        let first = test_clip(2, 1, 0.0, 2);
        let second = test_clip(2, 2, 1.0, 2);
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        let tap_dir = PathBuf::from("/tmp/nexora-taps-test");
        let (args, sources) = super::timeline_playback_audio_args(
            &[first, second],
            &media,
            &tracks,
            1,
            1.0,
            0.0,
            48000,
            2,
            4.0,
            Some(&tap_dir),
        );
        assert_eq!(sources.len(), 2);
        let joined = args.join(" ");
        // Отводные копии клипов и подмиксы дорожек есть в графе.
        assert!(joined.contains("asplit=2[pb0][tp0]"), "split: {joined}");
        assert!(joined.contains("asplit=2[pb1][tp1]"), "split: {joined}");
        assert!(joined.contains("[tp0]anull[tm1]"), "tap1: {joined}");
        assert!(joined.contains("[tp1]anull[tm2]"), "tap2: {joined}");
        // Дополнительные выходы в FIFO обеих дорожек.
        assert!(
            joined.contains("track1.fifo") && joined.contains("track2.fifo"),
            "fifo outputs: {joined}"
        );
        // Без каталога отводов граф прежний: ни asplit, ни FIFO.
        let (plain, _) = super::timeline_playback_audio_args(
            &[test_clip(2, 1, 0.0, 2), test_clip(2, 2, 1.0, 2)],
            &media,
            &tracks,
            1,
            1.0,
            0.0,
            48000,
            2,
            4.0,
            None,
        );
        let plain_joined = plain.join(" ");
        assert!(!plain_joined.contains("asplit"));
        assert!(!plain_joined.contains(".fifo"));
    }

    #[test]
    fn opacity_at_interpolates_holds_and_falls_back_to_base() {
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.opacity = 0.8;
        // Без ключей — базовая прозрачность.
        assert!((super::opacity_at(&clip, 0.5) - 0.8).abs() < 1e-9);
        clip.transform_keys = vec![
            super::TransformKey {
                time: 0.5,
                x: 0.0,
                y: 0.0,
                opacity: Some(1.0),
                scale: None,
                rotation: None,
            },
            super::TransformKey {
                time: 1.5,
                x: 0.0,
                y: 0.0,
                opacity: Some(0.0),
                scale: None,
                rotation: None,
            },
        ];
        assert!((super::opacity_at(&clip, 0.0) - 1.0).abs() < 1e-9); // удержание первого
        assert!((super::opacity_at(&clip, 1.0) - 0.5).abs() < 1e-9); // середина
        assert!((super::opacity_at(&clip, 2.0) - 0.0).abs() < 1e-9); // удержание последнего
                                                                     // Легаси-ключ без поля opacity в JSON — None, прозрачности не задаёт.
        let legacy: super::TransformKey =
            serde_json::from_str(r#"{"time":0.5,"x":1.0,"y":2.0}"#).unwrap();
        assert_eq!(legacy.opacity, None);
        // Экспортное дробление: интервал ключей 0.5→1.5 (1.0 с) делится на
        // подсегменты ≤0.5 с; статичные прозрачности — по серединам
        // интервалов (удержание краёв до/после ключей).
        let subs = super::expand_transform_keyframe_clips(&clip);
        assert_eq!(subs.len(), 4);
        let expected = [1.0, 0.75, 0.25, 0.0];
        for (sub, want) in subs.iter().zip(expected.iter()) {
            assert!((sub.opacity - want).abs() < 1e-9);
        }
    }

    #[test]
    fn scale_and_rotation_at_interpolate_hold_and_fallback() {
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.scale = 1.5;
        clip.rotation = 10.0;
        // Без ключей — базовые значения клипа.
        assert!((super::scale_at(&clip, 0.5) - 1.5).abs() < 1e-9);
        assert!((super::rotation_at(&clip, 0.5) - 10.0).abs() < 1e-9);
        clip.transform_keys = vec![
            super::TransformKey {
                time: 0.5,
                x: 0.0,
                y: 0.0,
                opacity: None,
                scale: Some(1.0),
                rotation: Some(0.0),
            },
            super::TransformKey {
                time: 1.5,
                x: 0.0,
                y: 0.0,
                opacity: None,
                scale: Some(2.0),
                rotation: Some(90.0),
            },
        ];
        assert!((super::scale_at(&clip, 0.0) - 1.0).abs() < 1e-9); // удержание первого
        assert!((super::scale_at(&clip, 1.0) - 1.5).abs() < 1e-9); // середина
        assert!((super::scale_at(&clip, 2.0) - 2.0).abs() < 1e-9); // удержание последнего
        assert!((super::rotation_at(&clip, 0.0) - 0.0).abs() < 1e-9);
        assert!((super::rotation_at(&clip, 1.0) - 45.0).abs() < 1e-9);
        assert!((super::rotation_at(&clip, 2.0) - 90.0).abs() < 1e-9);
        // Легаси-ключ без новых полей — None, значения не задаёт.
        let legacy: super::TransformKey =
            serde_json::from_str(r#"{"time":0.5,"x":1.0,"y":2.0,"opacity":0.5}"#).unwrap();
        assert_eq!(legacy.scale, None);
        assert_eq!(legacy.rotation, None);
        // Экспортное дробление scale-интервала 0.5→1.5: 4 подсегмента,
        // статичные масштаб/поворот — по серединам интервалов.
        let subs = super::expand_transform_keyframe_clips(&clip);
        assert_eq!(subs.len(), 4);
        let scales = [1.0, 1.25, 1.75, 2.0];
        let rotations = [0.0, 22.5, 67.5, 90.0];
        for (index, sub) in subs.iter().enumerate() {
            assert!((sub.scale - scales[index]).abs() < 1e-9);
            assert!((sub.rotation - rotations[index]).abs() < 1e-9);
        }
    }

    #[test]
    fn color_curves_filter_shapes_and_sanitizing() {
        let mut clip = test_clip(1, 0, 0.0, 1);
        assert_eq!(super::color_curves_filter(&clip), "");
        clip.curves = Some(super::ColorCurves::default());
        assert_eq!(super::color_curves_filter(&clip), "");
        let mut curves = super::ColorCurves::default();
        curves.master = vec![(0.0, 0.0), (0.5, 0.6), (1.0, 1.0)];
        // Не по порядку — билдер сортирует по x.
        curves.r = vec![(1.0, 0.9), (0.0, 0.1), (0.5, 0.5)];
        // NaN в канале g — точка отбрасывается, канал остаётся линейным.
        curves.g = vec![(f64::NAN, 0.5), (0.0, 0.0), (1.0, 1.0)];
        // Выход за диапазон в канале b — кламп в 0..1.
        curves.b = vec![(0.0, 0.0), (0.5, 1.7), (1.0, 1.0)];
        clip.curves = Some(curves);
        let filter = super::color_curves_filter(&clip);
        assert!(filter.starts_with(",curves="), "{filter}");
        assert!(
            filter.contains("all='0.000/0.000 0.500/0.600 1.000/1.000'"),
            "{filter}"
        );
        assert!(
            filter.contains("r='0.000/0.100 0.500/0.500 1.000/0.900'"),
            "{filter}"
        );
        assert!(!filter.contains("g='"), "{filter}");
        assert!(
            filter.contains("b='0.000/0.000 0.500/1.000 1.000/1.000'"),
            "{filter}"
        );
        // Легаси-JSON без поля curves — None (прежняя картинка).
        let mut value = serde_json::to_value(&clip).unwrap();
        value.as_object_mut().unwrap().remove("curves");
        let loaded: super::Clip = serde_json::from_value(value).unwrap();
        assert_eq!(loaded.curves, None);
    }

    #[test]
    fn cube_lut_parsing_validates_structure() {
        let rows = "0.0 0.0 0.0\n1.0 0.0 0.0\n0.0 1.0 0.0\n1.0 1.0 0.0\n".repeat(2);
        let text = format!(
            "# комментарий\nTITLE \"Test LUT\"\nLUT_3D_SIZE 2\nDOMAIN_MIN 0.0 0.0 0.0\nDOMAIN_MAX 1.0 1.0 1.0\nLUT_3D_DATA\n{rows}"
        );
        let (size, title) = super::parse_cube_lut(&text).unwrap();
        assert_eq!(size, 2);
        assert_eq!(title, "Test LUT");
        // Усечённые данные — ошибка с ожидаемым числом строк.
        let short = format!("LUT_3D_SIZE 2\n{}", "0.0 0.0 0.0\n".repeat(7));
        let error = super::parse_cube_lut(&short).unwrap_err();
        assert!(error.contains("ожидалось 8"), "{error}");
        // NaN в данных — ошибка.
        let nan = text.replace("0.0 1.0 0.0", "nan 1.0 0.0");
        let error = super::parse_cube_lut(&nan).unwrap_err();
        assert!(error.contains("нечисловая"), "{error}");
        // 1D LUT явно не поддерживается.
        let error = super::parse_cube_lut("LUT_1D_SIZE 4\n0.0 0.0 0.0\n").unwrap_err();
        assert!(error.contains("3D"), "{error}");
        // Без размера — ошибка.
        let error = super::parse_cube_lut("0.0 0.0 0.0\n").unwrap_err();
        assert!(error.contains("LUT_3D_SIZE"), "{error}");
        // Размер вне диапазона.
        let error = super::parse_cube_lut("LUT_3D_SIZE 1\n").unwrap_err();
        assert!(error.contains("2..=256"), "{error}");
    }

    #[test]
    fn clip_lut_chain_strength_and_existence() {
        let mut clip = test_clip(1, 0, 0.0, 1);
        assert_eq!(super::clip_lut_chain(&clip, "oa", "lb", "mc"), "");
        clip.lut = Some(super::ClipLut {
            path: "/nonexistent/nope.cube".to_string(),
            title: String::new(),
            size: 2,
            interp: super::LutInterp::Trilinear,
            strength: 1.0,
        });
        assert_eq!(super::clip_lut_chain(&clip, "oa", "lb", "mc"), "");
        let dir = std::env::temp_dir().join(format!("nexora-lut-filter-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let cube = dir.join("tiny.cube");
        std::fs::write(
            &cube,
            "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
        )
        .unwrap();
        let lut = super::ClipLut {
            path: cube.to_string_lossy().into_owned(),
            title: "tiny".to_string(),
            size: 2,
            interp: super::LutInterp::Trilinear,
            strength: 1.0,
        };
        clip.lut = Some(lut.clone());
        let filter = super::clip_lut_chain(&clip, "oa", "lb", "mc");
        assert!(
            filter.starts_with(",lut3d=file='") && filter.ends_with("tiny.cube':interp=trilinear"),
            "{filter}"
        );
        // Round-trip через JSON; легаси без поля — None.
        let loaded: super::Clip =
            serde_json::from_value(serde_json::to_value(&clip).unwrap()).unwrap();
        assert_eq!(loaded.lut, Some(lut));
        let mut value = serde_json::to_value(&clip).unwrap();
        value.as_object_mut().unwrap().remove("lut");
        let loaded: super::Clip = serde_json::from_value(value).unwrap();
        assert_eq!(loaded.lut, None);
        // Легаси-ClipLut без полей interp/strength — trilinear и 1.0.
        let legacy: super::ClipLut =
            serde_json::from_str(r#"{"path":"x.cube","title":"","size":2}"#).unwrap();
        assert_eq!(legacy.interp, super::LutInterp::default());
        assert_eq!(legacy.strength, 1.0);
        // Частичная сила — ветвление split/lut3d/blend; ноль — пусто.
        clip.lut.as_mut().unwrap().strength = 0.5;
        let partial = super::clip_lut_chain(&clip, "oa", "lb", "mc");
        assert!(
            partial.starts_with(",split[oa][lb];[lb]lut3d=")
                && partial.contains("[oa][mc]blend=all_opacity=0.5000"),
            "{partial}"
        );
        clip.lut.as_mut().unwrap().strength = 0.0;
        assert_eq!(super::clip_lut_chain(&clip, "oa", "lb", "mc"), "");
        clip.lut.as_mut().unwrap().strength = 1.0;
        clip.lut.as_mut().unwrap().interp = super::LutInterp::Tetrahedral;
        assert!(super::clip_lut_chain(&clip, "oa", "lb", "mc").contains("interp=tetrahedral"));
    }

    #[test]
    fn title_font_discovery_and_prefix_resolution() {
        let dir = std::env::temp_dir().join(format!("nexora-fonts-{}", std::process::id()));
        let nested = dir.join("sub/deep");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(dir.join("bFont.ttf"), b"x").unwrap();
        std::fs::write(nested.join("AFont.OTF"), b"x").unwrap();
        std::fs::write(dir.join("skip.txt"), b"x").unwrap();
        std::fs::write(dir.join("noext"), b"x").unwrap();
        let fonts = super::discover_title_fonts(&[dir.clone(), dir.clone()]);
        let names: Vec<&str> = fonts.iter().map(|font| font.name.as_str()).collect();
        assert_eq!(names, vec!["AFont.OTF", "bFont.ttf"]);
        // Резолвер: существующий файл, отсутствующий, по умолчанию.
        let mut clip = test_clip(1, 0, 0.0, 1);
        let mut style = super::TextStyle::default();
        style.font = Some(dir.join("bFont.ttf").to_string_lossy().into_owned());
        clip.text_style = Some(style);
        let prefix = super::resolved_title_font_prefix(&clip);
        assert!(
            prefix.starts_with("fontfile='") && prefix.contains("bFont.ttf"),
            "{prefix}"
        );
        clip.text_style.as_mut().unwrap().font = Some("/nonexistent/font.ttf".to_string());
        assert_eq!(
            super::resolved_title_font_prefix(&clip),
            super::title_font_prefix()
        );
        clip.text_style = None;
        assert_eq!(
            super::resolved_title_font_prefix(&clip),
            super::title_font_prefix()
        );
        // Легаси-стиль без поля font.
        let mut value = serde_json::to_value(super::TextStyle::default()).unwrap();
        value.as_object_mut().unwrap().remove("font");
        let loaded: super::TextStyle = serde_json::from_value(value).unwrap();
        assert_eq!(loaded.font, None);
    }

    #[test]
    fn synthetic_title_renders_with_chosen_font_file() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let default_prefix = super::title_font_prefix();
        let Some(font_path) = default_prefix
            .strip_prefix("fontfile='")
            .and_then(|rest| rest.strip_suffix("':"))
        else {
            eprintln!("::warning title=TITLEFONTTEST::no system font, skipped");
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("nexora-synth-titlefont-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let gray = dir.join("gray.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x808080:s=640x360:r=25:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                &gray.to_string_lossy(),
            ])
            .status();
        let Ok(status) = status else {
            eprintln!("::warning title=TITLEFONTTEST::ffmpeg unavailable, skipped");
            return;
        };
        assert!(status.success(), "lavfi gray generation failed");
        let media = vec![super::Media {
            id: 1,
            path: gray,
            duration: 1.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.duration = 1.0;
        clip.title = "TEST".to_string();
        let mut style = super::TextStyle::default();
        style.font = Some(font_path.to_string());
        clip.text_style = Some(style);
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        let out = dir.join("title-font.mp4");
        let rendered = super::render_mp4(
            &[clip],
            &media,
            640,
            360,
            25.0,
            1,
            1,
            &tracks,
            1.0,
            super::RenderProfile::Fast,
            false,
            &out,
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(rendered.is_ok(), "render failed: {rendered:?}");
        let frame = super::decode_frame(&out, 0.5).unwrap();
        let changed = frame
            .chunks_exact(4)
            .filter(|px| {
                (px[0] as i32 - 128).abs() > 25
                    || (px[1] as i32 - 128).abs() > 25
                    || (px[2] as i32 - 128).abs() > 25
            })
            .count();
        assert!(
            changed > 100,
            "title glyphs should mark the frame: {changed}"
        );
    }

    #[test]
    fn synthetic_lut_turns_gray_frame_red() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let dir = std::env::temp_dir().join(format!("nexora-synth-lut-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let cube = dir.join("all-red.cube");
        std::fs::write(
            &cube,
            "LUT_3D_SIZE 2\n1.0 0.0 0.0\n".repeat(1) + &"1.0 0.0 0.0\n".repeat(7),
        )
        .unwrap();
        let gray = dir.join("gray.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x808080:s=640x360:r=25:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                &gray.to_string_lossy(),
            ])
            .status();
        let Ok(status) = status else {
            eprintln!("::warning title=LUTTEST::ffmpeg unavailable, skipped");
            return;
        };
        assert!(status.success(), "lavfi gray generation failed");
        let media = vec![super::Media {
            id: 1,
            path: gray,
            duration: 1.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.duration = 1.0;
        clip.lut = Some(super::ClipLut {
            path: cube.to_string_lossy().into_owned(),
            title: "all red".to_string(),
            size: 2,
            interp: super::LutInterp::Tetrahedral,
            strength: 1.0,
        });
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        let out = dir.join("lut-red.mp4");
        let rendered = super::render_mp4(
            &[clip],
            &media,
            640,
            360,
            25.0,
            1,
            1,
            &tracks,
            1.0,
            super::RenderProfile::Fast,
            false,
            &out,
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(rendered.is_ok(), "render failed: {rendered:?}");
        let frame = super::decode_frame(&out, 0.5).unwrap();
        let i = (180 * 640 + 320) * 4;
        let (r, g, b) = (frame[i] as i32, frame[i + 1] as i32, frame[i + 2] as i32);
        assert!(
            r > 200 && g < 80 && b < 80,
            "LUT should turn gray frame red: r={r} g={g} b={b}"
        );
    }

    #[test]
    fn synthetic_lut_strength_mixes_with_original() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let dir = std::env::temp_dir().join(format!("nexora-synth-lut-mix-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let cube = dir.join("all-red.cube");
        std::fs::write(
            &cube,
            "LUT_3D_SIZE 2\n".to_string() + &"1.0 0.0 0.0\n".repeat(8),
        )
        .unwrap();
        let gray = dir.join("gray.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x808080:s=640x360:r=25:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                &gray.to_string_lossy(),
            ])
            .status();
        let Ok(status) = status else {
            eprintln!("::warning title=LUTMIXTEST::ffmpeg unavailable, skipped");
            return;
        };
        assert!(status.success(), "lavfi gray generation failed");
        let media = vec![super::Media {
            id: 1,
            path: gray,
            duration: 1.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.duration = 1.0;
        clip.lut = Some(super::ClipLut {
            path: cube.to_string_lossy().into_owned(),
            title: "all red".to_string(),
            size: 2,
            interp: super::LutInterp::Trilinear,
            strength: 0.5,
        });
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        let out = dir.join("lut-mix.mp4");
        let rendered = super::render_mp4(
            &[clip],
            &media,
            640,
            360,
            25.0,
            1,
            1,
            &tracks,
            1.0,
            super::RenderProfile::Fast,
            false,
            &out,
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(rendered.is_ok(), "render failed: {rendered:?}");
        let frame = super::decode_frame(&out, 0.5).unwrap();
        let i = (180 * 640 + 320) * 4;
        let (r, g, b) = (frame[i] as i32, frame[i + 1] as i32, frame[i + 2] as i32);
        assert!(
            (165..=220).contains(&r) && (40..=95).contains(&g) && (40..=95).contains(&b),
            "half-strength LUT should mix gray with red: r={r} g={g} b={b}"
        );
    }

    #[test]
    fn synthetic_overlay_lut_strength_mixes() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let dir = std::env::temp_dir().join(format!("nexora-synth-lut-ov-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let cube = dir.join("all-red.cube");
        std::fs::write(
            &cube,
            "LUT_3D_SIZE 2\n".to_string() + &"1.0 0.0 0.0\n".repeat(8),
        )
        .unwrap();
        let gray = dir.join("gray.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x808080:s=640x360:r=25:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                &gray.to_string_lossy(),
            ])
            .status();
        let Ok(status) = status else {
            eprintln!("::warning title=LUTOVTEST::ffmpeg unavailable, skipped");
            return;
        };
        assert!(status.success(), "lavfi gray generation failed");
        let media = vec![super::Media {
            id: 1,
            path: gray,
            duration: 1.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let mut base = test_clip(1, 0, 0.0, 1);
        base.duration = 1.0;
        let mut over = test_clip(2, 1, 0.0, 1);
        over.duration = 1.0;
        over.lut = Some(super::ClipLut {
            path: cube.to_string_lossy().into_owned(),
            title: "all red".to_string(),
            size: 2,
            interp: super::LutInterp::Trilinear,
            strength: 0.5,
        });
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        let out = dir.join("lut-overlay.mp4");
        let rendered = super::render_mp4(
            &[base, over],
            &media,
            640,
            360,
            25.0,
            2,
            1,
            &tracks,
            1.0,
            super::RenderProfile::Fast,
            false,
            &out,
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(rendered.is_ok(), "render failed: {rendered:?}");
        let frame = super::decode_frame(&out, 0.5).unwrap();
        let i = (180 * 640 + 320) * 4;
        let (r, g, b) = (frame[i] as i32, frame[i + 1] as i32, frame[i + 2] as i32);
        assert!(
            (165..=220).contains(&r) && (40..=95).contains(&g) && (40..=95).contains(&b),
            "overlay half-strength LUT should mix gray with red: r={r} g={g} b={b}"
        );
    }

    #[test]
    fn curve_insert_and_remove_nearest() {
        let pts = vec![(0.0, 0.0), (1.0, 1.0)];
        let pts = super::curve_insert_point(&pts, 0.5, 0.75);
        assert_eq!(pts, vec![(0.0, 0.0), (0.5, 0.75), (1.0, 1.0)]);
        // Та же x — замена, а не дубль.
        let pts = super::curve_insert_point(&pts, 0.5, 0.25);
        assert_eq!(pts, vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)]);
        // Удаление ближайшей; минимум две точки сохраняется.
        let pts = super::curve_remove_nearest(&pts, 0.51, 0.26);
        assert_eq!(pts, vec![(0.0, 0.0), (1.0, 1.0)]);
        let pts = super::curve_remove_nearest(&pts, 0.0, 0.0);
        assert_eq!(pts.len(), 2);
        // Координаты клампятся в 0..1.
        let pts = super::curve_insert_point(&pts, 1.5, -0.5);
        assert!(pts
            .iter()
            .all(|(x, y)| (0.0..=1.0).contains(x) && (0.0..=1.0).contains(y)));
    }

    #[test]
    fn synthetic_color_curves_boost_red_channel() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let dir = std::env::temp_dir().join(format!("nexora-synth-curves-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let gray = dir.join("gray.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x808080:s=640x360:r=25:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                &gray.to_string_lossy(),
            ])
            .status();
        let Ok(status) = status else {
            eprintln!("::warning title=CURVESTEST::ffmpeg unavailable, skipped");
            return;
        };
        assert!(status.success(), "lavfi gray generation failed");
        let media = vec![super::Media {
            id: 1,
            path: gray.clone(),
            duration: 1.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.duration = 1.0;
        let mut curves = super::ColorCurves::default();
        curves.r = vec![(0.0, 0.0), (0.5, 0.85), (1.0, 1.0)];
        clip.curves = Some(curves);
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        let out = dir.join("curves-boost.mp4");
        let rendered = super::render_mp4(
            &[clip],
            &media,
            640,
            360,
            25.0,
            1,
            1,
            &tracks,
            1.0,
            super::RenderProfile::Fast,
            false,
            &out,
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(rendered.is_ok(), "render failed: {rendered:?}");
        let frame = super::decode_frame(&out, 0.5).unwrap();
        let i = (180 * 640 + 320) * 4;
        let (r, g, b) = (frame[i] as i32, frame[i + 1] as i32, frame[i + 2] as i32);
        assert!(
            r > 170,
            "red channel should be boosted by curve: r={r} g={g} b={b}"
        );
        assert!(
            (100..=165).contains(&g) && (100..=165).contains(&b),
            "green/blue should stay near gray 128: r={r} g={g} b={b}"
        );
    }

    #[test]
    fn synthetic_opacity_keyframes_fade_exported_frame() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let dir = std::env::temp_dir().join(format!("nexora-synth-opacity-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let red = dir.join("red.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0xFF0000:s=640x360:r=25:d=2",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                &red.to_string_lossy(),
            ])
            .status();
        let Ok(status) = status else {
            eprintln!("::warning title=OPACITYTEST::ffmpeg unavailable, skipped");
            return;
        };
        assert!(status.success(), "lavfi red generation failed");
        let media = vec![super::Media {
            id: 1,
            path: red.clone(),
            duration: 2.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.duration = 2.0;
        clip.transform_keys = vec![
            super::TransformKey {
                time: 0.0,
                x: 0.0,
                y: 0.0,
                opacity: Some(1.0),
                scale: None,
                rotation: None,
            },
            super::TransformKey {
                time: 2.0,
                x: 0.0,
                y: 0.0,
                opacity: Some(0.0),
                scale: None,
                rotation: None,
            },
        ];
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        let out = dir.join("opacity-fade.mp4");
        let rendered = super::render_mp4(
            &[clip],
            &media,
            640,
            360,
            25.0,
            1,
            1,
            &tracks,
            1.0,
            super::RenderProfile::Fast,
            false,
            &out,
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(rendered.is_ok(), "render failed: {rendered:?}");
        let early = super::decode_frame(&out, 0.25).unwrap();
        let late = super::decode_frame(&out, 1.75).unwrap();
        let center_red = |frame: &[u8]| -> u32 {
            let i = (180 * 640 + 320) * 4;
            frame[i] as u32
        };
        assert!(
            center_red(&early) > 150,
            "early frame should be mostly opaque red: {}",
            center_red(&early)
        );
        assert!(
            center_red(&late) < 90,
            "late frame should fade toward black base: {}",
            center_red(&late)
        );
    }

    #[test]
    fn synthetic_render_at_ntsc_rate_reports_fractional_fps() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let dir = std::env::temp_dir().join(format!("nexora-synth-ntsc-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("src.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x204080:s=640x360:r=25:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                &src.to_string_lossy(),
            ])
            .status();
        let Ok(status) = status else {
            eprintln!("::warning title=NTSCCTEST::ffmpeg unavailable, skipped");
            return;
        };
        assert!(status.success(), "lavfi generation failed");
        let media = vec![super::Media {
            id: 1,
            path: src,
            duration: 1.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: false,
            favorite: false,
            is_image: false,
        }];
        let mut clip = test_clip(1, 0, 0.0, 1);
        clip.duration = 1.0;
        let tracks = vec![
            super::TrackControl::default(),
            super::TrackControl::default(),
        ];
        let out = dir.join("ntsc29.mp4");
        let ntsc29 = 30000.0 / 1001.0;
        let rendered = super::render_mp4(
            &[clip],
            &media,
            640,
            360,
            ntsc29,
            1,
            1,
            &tracks,
            1.0,
            super::RenderProfile::Fast,
            false,
            &out,
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(rendered.is_ok(), "render failed: {rendered:?}");
        let probed = super::probe(1, out).expect("probe rendered file");
        assert!(
            (probed.fps - ntsc29).abs() < 0.05,
            "output fps should be NTSC 29.97, got {}",
            probed.fps
        );
    }
}

struct TempFileCleanup(Vec<PathBuf>);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        for path in self.0.drain(..) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn export_staging_path(destination: &Path) -> PathBuf {
    static NEXT_EXPORT_ID: AtomicU64 = AtomicU64::new(0);
    let sequence = NEXT_EXPORT_ID.fetch_add(1, Ordering::Relaxed);
    let staged_name = format!(".nexora-export-{}-{sequence}.tmp.mp4", std::process::id());
    destination
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(staged_name)
}

fn reserve_export_staging_file(destination: &Path) -> std::io::Result<PathBuf> {
    for _ in 0..100 {
        let candidate = export_staging_path(destination);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "не удалось зарезервировать уникальный временный файл экспорта",
    ))
}

fn publish_export_file(staged: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::rename(staged, destination)
}

/// Все аудиосегменты экспорта приводятся к одной раскладке: concat и amix
/// требуют совпадающих формата и channel layout у всех входов, иначе
/// mono-клип рядом со stereo-клипом ломает рендер.
const EXPORT_STEREO_AUDIO: &str = "aformat=sample_rates=48000:channel_layouts=stereo";

/// Разбор строки ffmpeg `-progress` (`out_time_ms=1234567`, микросекунды).
fn ffmpeg_progress_ms(line: &str) -> Option<u64> {
    line.trim()
        .strip_prefix("out_time_ms=")?
        .trim()
        .parse()
        .ok()
}

fn export_progress_fraction(out_time_ms: u64, duration: f64) -> f64 {
    if duration > 0.0 && duration.is_finite() {
        (out_time_ms as f64 / 1_000_000.0 / duration).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Запас для точного input-seek при экспорте: ffmpeg с `-ss` перед `-i`
/// прыгает к ключевому кадру не позже точки и отбрасывает кадры до неё;
/// точную границу внутри фильтра задаёт trim/atrim с относительным
/// стартом (метки времени после input-seek начинаются от точки seek).
const EXPORT_SEEK_MARGIN: f64 = 5.0;

/// Возвращает (позиция input-seek, относительный старт trim) для клипа,
/// начинающегося в source_in исходника. Для коротких source_in seek не
/// нужен: (0.0, source_in). Инвариант: seek + trim_start == source_in.
fn export_input_seek(source_in: f64) -> (f64, f64) {
    let source_in = source_in.max(0.0);
    if source_in > EXPORT_SEEK_MARGIN {
        (source_in - EXPORT_SEEK_MARGIN, EXPORT_SEEK_MARGIN)
    } else {
        (0.0, source_in)
    }
}

fn push_export_input(args: &mut Vec<String>, path: &Path, source_in: f64) -> f64 {
    if path_looks_like_image(path) {
        push_image_loop_args(args);
    }
    let (seek, trim_start) = export_input_seek(source_in);
    if seek > 0.0 {
        args.push("-ss".into());
        args.push(format!("{seek:.4}"));
    }
    args.push("-i".into());
    args.push(path.to_string_lossy().into_owned());
    trim_start
}

/// Аргументы видеокодера экспорта: программный libx264 или h264_vaapi.
/// У VA-API вместо CRF используется постоянный QP с тем же значением.
fn export_video_encoder_args(use_vaapi: bool, profile: RenderProfile) -> Vec<String> {
    if use_vaapi {
        vec!["h264_vaapi".into(), "-qp".into(), profile.crf().to_string()]
    } else {
        vec![
            "libx264".into(),
            "-preset".into(),
            profile.encoder_preset().into(),
            "-crf".into(),
            profile.crf().to_string(),
        ]
    }
}

fn first_vaapi_render_node() -> Option<PathBuf> {
    vaapi_render_node_in(Path::new("/dev/dri"))
}

/// Первый рендер-узел DRM (`renderD*`) в каталоге; выбор по имени файла.
fn vaapi_render_node_in(dir: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().starts_with("renderD"))
                .unwrap_or(false)
        })
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

fn encoders_output_mentions_h264_vaapi(text: &str) -> bool {
    text.lines().any(|line| line.contains("h264_vaapi"))
}

fn ffmpeg_supports_h264_vaapi() -> bool {
    let Ok(output) = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
    else {
        return false;
    };
    encoders_output_mentions_h264_vaapi(&String::from_utf8_lossy(&output.stdout))
}

/// Доступен ли аппаратный путь VA-API (декод+энкод) — см. `vaapi_usable`.
pub fn vaapi_encode_available() -> bool {
    vaapi_usable()
}

/// Полная пригодность VA-API: рендер-узел DRM, энкодер в FFmpeg и
/// успешные пробные кодирование и декодирование одного кадра.
/// Результат кешируется на сессию: пробы запускают FFmpeg.
pub fn vaapi_usable() -> bool {
    static CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        let Some(device) = first_vaapi_render_node() else {
            return false;
        };
        ffmpeg_supports_h264_vaapi() && probe_vaapi_encode(&device) && probe_vaapi_decode(&device)
    })
}

fn probe_vaapi_encode(device: &Path) -> bool {
    let dev = device.to_string_lossy().into_owned();
    let output = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=1:d=0.1",
            "-vaapi_device",
            dev.as_str(),
            "-vf",
            "format=nv12,hwupload",
            "-c:v",
            "h264_vaapi",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ])
        .output();
    matches!(output, Ok(out) if out.status.success())
}

fn probe_vaapi_decode(device: &Path) -> bool {
    let dir = std::env::temp_dir().join(format!("nexora-vaapi-probe-{}", std::process::id()));
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let file = dir.join("probe.mp4");
    let file_arg = file.to_string_lossy().into_owned();
    let generated = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=25:d=0.2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            file_arg.as_str(),
        ])
        .status();
    if !matches!(generated, Ok(status) if status.success()) {
        return false;
    }
    let dev = device.to_string_lossy().into_owned();
    let decoded = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-hwaccel",
            "vaapi",
            "-hwaccel_device",
            dev.as_str(),
            "-hwaccel_output_format",
            "vaapi",
            "-i",
            file_arg.as_str(),
            "-vf",
            "hwdownload,format=nv12",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ])
        .output();
    matches!(decoded, Ok(out) if out.status.success())
}

/// Результат офлайн-замера громкости таймлайна (ffmpeg loudnorm).
#[derive(Clone, Copy, Debug)]
pub struct LoudnessReport {
    /// Интегрированная громкость, LUFS.
    pub integrated_lufs: f64,
    /// Истинный пик, dBTP.
    pub true_peak_dbtp: f64,
    /// Диапазон громкости (LRA), LU.
    pub lra_lu: f64,
}

fn parse_loudnorm_report(stderr: &str) -> Option<LoudnessReport> {
    let start = stderr.rfind('{')?;
    let block = &stderr[start..];
    let end = block.find('}')?;
    let json = &block[..=end];
    let get = |key: &str| -> Option<f64> {
        let needle = format!("\"{key}\"");
        let after = json.split(&needle).nth(1)?;
        let number: String = after
            .chars()
            .skip_while(|c| !c.is_ascii_digit() && *c != '-' && *c != '.')
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
            .collect();
        number.parse().ok()
    };
    Some(LoudnessReport {
        integrated_lufs: get("input_i")?,
        true_peak_dbtp: get("input_tp")?,
        lra_lu: get("input_lra")?,
    })
}

/// Офлайн-замер громкости аудиомикса таймлайна: строится та же аудиосхема,
/// что в экспорте (видимые/нескрытые дорожки, mute/solo, громкости клипов,
/// дорожек и мастера), микс пропускается через loudnorm в один проход.
pub fn measure_timeline_loudness(
    clips: &[Clip],
    media: &[Media],
    video_tracks: usize,
    audio_tracks: usize,
    tracks: &[TrackControl],
    master_volume: f64,
) -> Result<LoudnessReport, String> {
    let duration = timeline_content_duration(clips, media, video_tracks, audio_tracks);
    if duration <= 0.001 {
        return Err("На таймлайне нет содержимого для замера.".to_owned());
    }
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "info".into()];
    let mut graph = String::new();
    let mut labels: Vec<String> = Vec::new();
    let mut input_count = 0_usize;
    for clip in clips {
        if clip.duration <= 0.0 || clip.start >= duration {
            continue;
        }
        let Some(asset) = media
            .iter()
            .find(|asset| asset.id == clip.media_id && asset.has_audio)
        else {
            continue;
        };
        if !track_audio_audible(tracks, clip.track, video_tracks) {
            continue;
        }
        let volume = audible_volume(clip, tracks, master_volume);
        if volume <= 0.0001 {
            continue;
        }
        let input_id = input_count;
        input_count += 1;
        let trim_start = push_export_input(&mut args, &asset.path, clip.source_in);
        let label = format!("meas{input_id}");
        let delay = (clip.start.max(0.0) * 1000.0) as u64;
        let speed = atempo_chain(clip.speed);
        let pan = track_pan_filter(clip.track, tracks, true);
        graph.push_str(&format!("[{input_id}:a:0]atrim=start={trim_start:.4}:duration={:.4},asetpts=PTS-STARTPTS,{speed},aresample=48000,{EXPORT_STEREO_AUDIO},volume={volume:.4}{pan},adelay={delay}|{delay},apad,atrim=duration={duration:.4}[{label}];", clip.duration * clip.speed));
        labels.push(format!("[{label}]"));
    }
    if labels.is_empty() {
        return Err("На таймлайне нет слышимого аудио для замера.".to_owned());
    }
    if labels.len() == 1 {
        graph.push_str(&format!("{}anull[aout];", labels[0]));
    } else {
        graph.push_str(&format!(
            "{}amix=inputs={}:duration=longest:dropout_transition=0:normalize=0[aout];",
            labels.concat(),
            labels.len()
        ));
    }
    graph.push_str(
        "[aout]alimiter=limit=0.89,loudnorm=I=-16:TP=-1.5:LRA=11:print_format=json[lnout]",
    );
    args.extend([
        "-filter_complex".into(),
        graph,
        "-map".into(),
        "[lnout]".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]);
    let output = Command::new("ffmpeg")
        .args(&args)
        .output()
        .map_err(|error| format!("не удалось запустить ffmpeg: {error}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let Some(report) = parse_loudnorm_report(&stderr) else {
        let tail: Vec<&str> = stderr.lines().rev().take(4).collect();
        return Err(format!(
            "не удалось разобрать результат loudnorm: {}",
            tail.join(" | ")
        ));
    };
    Ok(report)
}

/// Фейды перехода видеоклипа на той же дорожке (логика как в экспорте V1
/// и в превью): fade_in — если у клипа есть переход и предыдущий клип
/// примыкает, fade_out — если следующий клип входит с переходом.
/// Звуковое окно следования клипа с переходами: ручки `h_in`/`h_out` в
/// секундах таймлайна (урезаны запасом кадров именно этого клипа) и
/// локальные окна гейна относительно `clip.start - h_in`.
pub struct ClipAudioWindow {
    pub h_in: f64,
    pub h_out: f64,
    pub in_win: Option<(f64, f64)>,
    pub out_win: Option<(f64, f64)>,
}

pub fn clip_audio_window(
    clip: &Clip,
    clips: &[Clip],
    media: &[Media],
    video_tracks: usize,
    effs: &[EffTransition],
) -> ClipAudioWindow {
    let video_id = if clip.track >= video_tracks {
        linked_counterpart_in(clip, clips, true, video_tracks).map(|partner| partner.id)
    } else {
        Some(clip.id)
    };
    let (eff_in, eff_out) = match video_id {
        Some(video_id) => (
            effs.iter().find(|e| e.right_id == video_id).copied(),
            effs.iter().find(|e| e.left_id == video_id).copied(),
        ),
        None => (None, None),
    };
    let speed = clip.speed.clamp(0.25, 4.0);
    let asset_duration = media
        .iter()
        .find(|asset| asset.id == clip.media_id)
        .map(|asset| asset.duration)
        .unwrap_or(0.0);
    let h_in = eff_in
        .map(|e| e.half.min((clip.source_in / speed).max(0.0)))
        .unwrap_or(0.0);
    let h_out = eff_out
        .map(|e| {
            e.half
                .min(((asset_duration - (clip.source_in + clip.duration * speed)) / speed).max(0.0))
        })
        .unwrap_or(0.0);
    let ext_start = clip.start - h_in;
    let in_win = eff_in.map(|e| (e.cut - e.half - ext_start, e.duration));
    let out_win = eff_out.map(|e| (e.cut - e.half - ext_start, e.duration));
    ClipAudioWindow {
        h_in,
        h_out,
        in_win,
        out_win,
    }
}

fn linked_counterpart_in<'a>(
    clip: &Clip,
    clips: &'a [Clip],
    video_side: bool,
    video_tracks: usize,
) -> Option<&'a Clip> {
    let group = clip.link_group?;
    clips.iter().find(|candidate| {
        candidate.id != clip.id
            && candidate.link_group == Some(group)
            && if video_side {
                candidate.track < video_tracks
            } else {
                candidate.track >= video_tracks
            }
    })
}

/// Аудио-фейд связанного видеоклипа для экспортного микса: переход пары
/// применяется к фактическому слышимому потоку (партнёр на A-дорожке).
fn export_partner_audio_fade(
    clip: &Clip,
    clips: &[Clip],
    media: &[Media],
    video_tracks: usize,
    effs: &[EffTransition],
) -> (f64, f64, String) {
    let window = clip_audio_window(clip, clips, media, video_tracks, effs);
    let fade = audio_junction_gain_filter(window.in_win, window.out_win);
    (window.h_in, window.h_out, fade)
}

/// Описание одного живого аудио-источника движка воспроизведения
/// (для журнала: что именно звучит прямо сейчас).
#[derive(Clone, Debug)]
pub struct AudioSourceDesc {
    pub clip_id: u64,
    pub track: usize,
    pub path: PathBuf,
    pub volume: f64,
    pub speed: f64,
}

/// Аргументы FFmpeg для единого смешанного потока воспроизведения
/// таймлайна с позиции `from`: все слышимые клипы дальше позиции
/// выставляются по adelay в один граф (предпросмотр слышит те же
/// стыки и переходы, что экспорт построит позже), мастер ограничен
/// лимитером. Возвращает также описания источников для журнала.
/// Новые старты клипов одной дорожки после ripple-удаления диапазона
/// [removed_start, removed_end): заблокированная дорожка не двигается;
/// клипы после диапазона сдвигаются влево на его длину, но старт никогда
/// не бывает раньше конца предыдущего клипа этой дорожки — перекрытий
/// не возникает даже при клипах, наезжающих на удалённую границу.
/// Интервалы должны идти по возрастанию start; длительности сохраняются.
pub fn ripple_delete_starts(
    intervals: &[(f64, f64)],
    removed_start: f64,
    removed_end: f64,
    locked: bool,
) -> Vec<f64> {
    if locked {
        return intervals.iter().map(|(start, _)| *start).collect();
    }
    let shift = (removed_end - removed_start).max(0.0);
    let mut result = Vec::with_capacity(intervals.len());
    let mut prev_end = 0.0_f64;
    for &(start, end) in intervals {
        let new_start = if start >= removed_end - 0.001 {
            (start - shift).max(prev_end)
        } else {
            start
        };
        result.push(new_start);
        prev_end = new_start + (end - start).max(0.0);
    }
    result
}

pub fn timeline_playback_audio_args(
    clips: &[Clip],
    media: &[Media],
    tracks: &[TrackControl],
    video_tracks: usize,
    master_volume: f64,
    from: f64,
    sample_rate: u32,
    channels: u16,
    total_duration: f64,
    tap_dir: Option<&std::path::Path>,
) -> (Vec<String>, Vec<AudioSourceDesc>) {
    let from = from.max(0.0);
    let window = (total_duration - from).max(0.05);
    let layout = if channels >= 2 { "stereo" } else { "mono" };
    let audible_here = |clip: &Clip| -> bool {
        track_audio_audible(tracks, clip.track, video_tracks)
            && audible_volume(clip, tracks, master_volume) > 0.0001
    };
    let effs = effective_transitions(clips, media, video_tracks);
    let mut args: Vec<String> = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
    ];
    let mut graph = String::new();
    let mut labels: Vec<String> = Vec::new();
    let mut sources: Vec<AudioSourceDesc> = Vec::new();
    for clip in clips {
        if clip.duration <= 0.0 {
            continue;
        }
        let Some(asset) = media
            .iter()
            .find(|asset| asset.id == clip.media_id && asset.has_audio && asset.path.is_file())
        else {
            continue;
        };
        if !audible_here(clip) {
            continue;
        }
        // Видеоклип со слышимой связанной аудиопарой молчим: звук
        // однократно из пары, дублирования нет.
        if clip.track < video_tracks {
            if let Some(partner) = linked_counterpart_in(clip, clips, false, video_tracks) {
                if audible_here(partner) {
                    continue;
                }
            }
        }
        let speed = clip.speed.clamp(0.25, 4.0);
        let audio_window = clip_audio_window(clip, clips, media, video_tracks, &effs);
        let ext_start = clip.start - audio_window.h_in;
        let ext_end = clip.end() + audio_window.h_out;
        if ext_end <= from {
            continue;
        }
        let seg_start = ext_start.max(from);
        let shift = seg_start - ext_start;
        let trim_start = clip.source_in - audio_window.h_in * speed + shift * speed;
        let src_duration = ((ext_end - seg_start) * speed).max(0.0);
        if src_duration <= 0.0 {
            continue;
        }
        let volume = audible_volume(clip, tracks, master_volume);
        let in_win = audio_window.in_win.map(|(start, dur)| (start - shift, dur));
        let out_win = audio_window
            .out_win
            .map(|(start, dur)| (start - shift, dur));
        let fade = audio_junction_gain_filter(in_win, out_win);
        let pan = track_pan_filter(clip.track, tracks, channels >= 2);
        let input_id = sources.len();
        args.push("-ss".to_owned());
        args.push(format!("{trim_start:.4}"));
        args.push("-i".to_owned());
        args.push(asset.path.to_string_lossy().into_owned());
        let label = format!("pb{input_id}");
        let delay_ms = ((seg_start - from) * 1000.0).max(0.0) as u64;
        let delay = if channels >= 2 {
            format!("{delay_ms}|{delay_ms}")
        } else {
            format!("{delay_ms}")
        };
        graph.push_str(&format!(
            "[{input_id}:a:0]atrim=start=0:duration={src_duration:.4},asetpts=PTS-STARTPTS,{},aresample={sample_rate},aformat=sample_rates={sample_rate}:channel_layouts={layout},volume={volume:.4}{pan}{fade},adelay={delay},apad,atrim=duration={window:.4}[{label}];",
            atempo_chain(speed)
        ));
        if tap_dir.is_some() {
            graph.push_str(&format!("[{label}]asplit=2[{label}][tp{input_id}];"));
        }
        labels.push(format!("[{label}]"));
        sources.push(AudioSourceDesc {
            clip_id: clip.id,
            track: clip.track,
            path: asset.path.clone(),
            volume,
            speed,
        });
    }
    if sources.is_empty() {
        return (Vec::new(), Vec::new());
    }
    if labels.len() == 1 {
        graph.push_str(&format!("{}anull[pbin];", labels[0]));
    } else {
        graph.push_str(&format!(
            "{}amix=inputs={}:duration=longest:dropout_transition=0:normalize=0[pbin];",
            labels.concat(),
            labels.len()
        ));
    }
    graph.push_str("[pbin]alimiter=limit=0.89[aout]");
    let mut tap_outputs: Vec<(i32, std::path::PathBuf)> = Vec::new();
    if let Some(dir) = tap_dir {
        // Подмиксы дорожек из отводных копий клипов (tp) — те же
        // задержки и громкости, что у мастер-микса, но по дорожкам.
        let mut by_track: std::collections::BTreeMap<i32, Vec<String>> =
            std::collections::BTreeMap::new();
        for (index, source) in sources.iter().enumerate() {
            by_track
                .entry(source.track as i32)
                .or_default()
                .push(format!("[tp{index}]"));
        }
        for (track, track_labels) in &by_track {
            let tap_label = format!("tm{track}");
            if track_labels.len() == 1 {
                graph.push_str(&format!("{}anull[{tap_label}];", track_labels[0]));
            } else {
                graph.push_str(&format!(
                    "{}amix=inputs={}:duration=longest:dropout_transition=0:normalize=0[{tap_label}];",
                    track_labels.concat(),
                    track_labels.len()
                ));
            }
            tap_outputs.push((*track, dir.join(format!("track{track}.fifo"))));
        }
    }
    args.extend([
        "-filter_complex".to_owned(),
        graph,
        "-map".to_owned(),
        "[aout]".to_owned(),
        "-f".to_owned(),
        "s16le".to_owned(),
        "-ac".to_owned(),
        channels.to_string(),
        "-ar".to_owned(),
        sample_rate.to_string(),
        "pipe:1".to_owned(),
    ]);
    for (track, path) in &tap_outputs {
        args.extend([
            "-map".to_owned(),
            format!("[tm{track}]"),
            "-f".to_owned(),
            "s16le".to_owned(),
            "-ac".to_owned(),
            channels.to_string(),
            "-ar".to_owned(),
            sample_rate.to_string(),
            path.to_string_lossy().into_owned(),
        ]);
    }
    (args, sources)
}

/// Аргументы FFmpeg для звука монитора источника (один файл, In–Out).
pub fn source_playback_audio_args(
    path: &Path,
    at: f64,
    duration: f64,
    sample_rate: u32,
    channels: u16,
) -> Vec<String> {
    let layout = if channels >= 2 { "stereo" } else { "mono" };
    vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-ss".to_owned(),
        format!("{:.4}", at.max(0.0)),
        "-t".to_owned(),
        format!("{:.4}", duration.max(0.05)),
        "-i".to_owned(),
        path.to_string_lossy().into_owned(),
        "-filter_complex".to_owned(),
        format!("[0:a:0]aresample={sample_rate},aformat=sample_rates={sample_rate}:channel_layouts={layout},alimiter=limit=0.89[aout]"),
        "-map".to_owned(),
        "[aout]".to_owned(),
        "-f".to_owned(),
        "s16le".to_owned(),
        "-ac".to_owned(),
        channels.to_string(),
        "-ar".to_owned(),
        sample_rate.to_string(),
        "pipe:1".to_owned(),
    ]
}

pub fn render_mp4(
    clips: &[Clip],
    media: &[Media],
    width: u32,
    height: u32,
    fps: f64,
    video_tracks: usize,
    audio_tracks: usize,
    tracks: &[TrackControl],
    master_volume: f64,
    profile: RenderProfile,
    use_vaapi: bool,
    destination: &Path,
    process_slot: Arc<Mutex<Option<Child>>>,
    cancel: Arc<AtomicBool>,
    progress: Arc<dyn Fn(f64) + Send + Sync>,
) -> Result<String, String> {
    let width = width.clamp(320, 7680);
    let height = height.clamp(320, 4320);
    let fps = if fps.is_finite() {
        fps.clamp(1.0, 120.0)
    } else {
        24.0
    };
    // VA-API включается только при реальном наличии рендер-узла DRM и
    // энкодера h264_vaapi в системном FFmpeg; иначе — программный libx264.
    let vaapi_device = if use_vaapi {
        first_vaapi_render_node().filter(|_| ffmpeg_supports_h264_vaapi())
    } else {
        None
    };
    let use_vaapi = vaapi_device.is_some();
    let mut video_clips: Vec<Clip> = clips
        .iter()
        .filter(|clip| {
            clip.track == 0
                && media
                    .iter()
                    .any(|asset| asset.id == clip.media_id && asset.has_video)
        })
        .flat_map(expand_transform_keyframe_clips)
        .collect();
    video_clips.sort_by(|a, b| a.start.total_cmp(&b.start));
    let duration = timeline_content_duration(clips, media, video_tracks, audio_tracks);
    if duration <= 0.001 {
        return Err("На видеодорожках нет видеоклипов.".to_owned());
    }

    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-progress".into(),
        "pipe:2".into(),
        "-y".into(),
    ];
    if let Some(device) = &vaapi_device {
        args.push("-vaapi_device".into());
        args.push(device.to_string_lossy().into_owned());
        args.push("-hwaccel".into());
        args.push("vaapi".into());
        args.push("-hwaccel_device".into());
        args.push(device.to_string_lossy().into_owned());
        args.push("-hwaccel_output_format".into());
        args.push("vaapi".into());
    }
    let mut graph = String::new();
    let effs = effective_transitions(clips, media, video_tracks);
    struct BaseEntry {
        v: String,
        trans_from_prev: Option<(TransitionKind, f64, f64)>,
        clip_end: Option<f64>,
    }
    let mut base_entries: Vec<BaseEntry> = Vec::new();
    let mut base_audio: Vec<String> = Vec::new();
    let mut input_count = 0_usize;
    let staged_destination = reserve_export_staging_file(destination).map_err(|error| {
        format!("не удалось создать временный файл экспорта рядом с назначением: {error}")
    })?;
    let mut temp_files = TempFileCleanup(vec![staged_destination.clone()]);
    let mut timeline_end = 0.0_f64;
    let mut segment_id = 0_usize;

    for clip in &video_clips {
        if clip.start + 0.001 < timeline_end {
            return Err("V1-клипы перекрываются. Раздвиньте их перед экспортом.".to_owned());
        }
        let gap = (clip.start - timeline_end).max(0.0);
        if gap > 0.01 {
            let v = format!("gapv{segment_id}");
            graph.push_str(&format!(
                "color=c=black:s={width}x{height}:r={fps:.3}:d={gap:.4},format=yuv420p,setsar=1[{v}];"
            ));
            base_entries.push(BaseEntry {
                v,
                trans_from_prev: None,
                clip_end: None,
            });
            timeline_end += gap;
            segment_id += 1;
        }

        let asset = media
            .iter()
            .find(|asset| asset.id == clip.media_id)
            .ok_or("Источник клипа не найден.")?;
        if !asset.has_video {
            continue;
        }
        // Скрытая V1: картинка — чёрный сегмент той же длительности, звук
        // клипа сохраняется (если дорожка не muted и нет чужого audio-соло).
        if !video_track_visible(tracks, clip.track, video_tracks) {
            let v = format!("gapv{segment_id}");
            graph.push_str(&format!(
                "color=c=black:s={width}x{height}:r={fps:.3}:d={:.4},format=yuv420p,setsar=1[{v}];",
                clip.duration
            ));
            base_entries.push(BaseEntry {
                v,
                trans_from_prev: None,
                clip_end: None,
            });
            if asset.has_audio {
                let hidden_input = input_count;
                input_count += 1;
                let audio_trim_start = push_export_input(&mut args, &asset.path, clip.source_in);
                let effective_volume = if track_audio_audible(tracks, clip.track, video_tracks) {
                    audible_volume(clip, tracks, master_volume)
                } else {
                    0.0
                };
                let a = format!("a{segment_id}");
                let delay = (clip.start.max(0.0) * 1000.0) as u64;
                let pan = track_pan_filter(clip.track, tracks, true);
                graph.push_str(&format!("[{hidden_input}:a:0]atrim=start={:.4}:duration={:.4},asetpts=PTS-STARTPTS,{},aresample=48000,{EXPORT_STEREO_AUDIO},volume={:.4}{pan},adelay={delay}|{delay}[{a}];", audio_trim_start, clip.duration * clip.speed, atempo_chain(clip.speed), effective_volume));
                base_audio.push(a);
            }
            timeline_end = clip.end();
            segment_id += 1;
            continue;
        }
        let eff_in = effs.iter().find(|e| e.right_id == clip.id).copied();
        let eff_out = effs.iter().find(|e| e.left_id == clip.id).copied();
        let prev_clip_end = base_entries.last().and_then(|entry| entry.clip_end);
        let trans_from_prev = match (eff_in, prev_clip_end) {
            (Some(e), Some(end)) if (end - clip.start).abs() <= 0.02 => {
                Some((e.kind, e.half, e.cut))
            }
            _ => None,
        };
        let ext_in = trans_from_prev.map(|(_, half, _)| half).unwrap_or(0.0);
        let ext_out = eff_out.map(|e| e.half).unwrap_or(0.0);
        let ext_dur = clip.duration + ext_in + ext_out;
        let speed_v = clip.speed.clamp(0.25, 4.0);
        let input_id = input_count;
        input_count += 1;
        let trim_start =
            push_export_input(&mut args, &asset.path, clip.source_in - ext_in * speed_v);
        let video_label = format!("v{segment_id}");
        let audio_label = format!("a{segment_id}");
        let has_transform = clip.rotation.abs() > 0.01
            || clip.transform_x.abs() > 0.01
            || clip.transform_y.abs() > 0.01;
        let framing = if has_transform {
            format!(
                "scale=trunc(iw*{:.4}/2)*2:trunc(ih*{:.4}/2)*2",
                clip.scale, clip.scale
            )
        } else if clip.scale > 1.0 {
            format!("scale=trunc(iw*{:.4}/2)*2:trunc(ih*{:.4}/2)*2,crop={width}:{height}:(iw-ow)/2:(ih-oh)/2", clip.scale, clip.scale)
        } else {
            format!("scale=trunc(iw*{:.4}/2)*2:trunc(ih*{:.4}/2)*2,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2", clip.scale, clip.scale)
        };
        let rotation = if has_transform {
            transform_block(
                width,
                height,
                clip.rotation,
                transform_offset_px(clip.transform_x, width as f64, TRANSFORM_REFERENCE_WIDTH),
                transform_offset_px(clip.transform_y, height as f64, TRANSFORM_REFERENCE_HEIGHT),
            )
        } else {
            String::new()
        };
        let balance = format!(
            "colorbalance=rs={:.4}:gs={:.4}:bs={:.4}:rm={:.4}:gm={:.4}:bm={:.4}:rh={:.4}:gh={:.4}:bh={:.4}",
            clip.lift[0], clip.lift[1], clip.lift[2], clip.gamma[0], clip.gamma[1], clip.gamma[2], clip.gain[0], clip.gain[1], clip.gain[2]
        );
        let curves = color_curves_filter(clip);
        let lut = clip_lut_chain(
            clip,
            &format!("eb{segment_id}o"),
            &format!("eb{segment_id}l"),
            &format!("eb{segment_id}m"),
        );
        let download = if use_vaapi && !asset.is_image {
            "hwdownload,format=nv12,"
        } else {
            ""
        };
        let effect_filter = clip.effect.ffmpeg_filter(clip.effect_intensity);
        let title_filter = if clip.title.trim().is_empty() {
            String::new()
        } else {
            let title_path = unique_title_temp_path("kadrix-title", segment_id);
            std::fs::write(&title_path, clip.title.as_bytes())
                .map_err(|error| format!("не удалось создать файл титра: {error}"))?;
            temp_files.0.push(title_path.clone());
            let path = escape_filter_path(&title_path.to_string_lossy());
            let beats = clip_beats_local(clip, &asset.path);
            title_chain(
                &path,
                &resolved_title_font_prefix(clip),
                clip,
                height,
                -ext_in,
                &beats,
            )
        };
        let opacity = clip.opacity.clamp(0.0, 1.0);
        let video_tail = if opacity < 0.999 {
            format!(
                ",fps={fps:.3},format=rgba,colorchannelmixer=aa={opacity:.4},format=yuva420p[vop{segment_id}];color=c=black:s={width}x{height}:r={fps:.3}:d={:.4},format=rgba[vbase{segment_id}];[vbase{segment_id}][vop{segment_id}]overlay=0:0:eof_action=pass:shortest=1[{video_label}];",
                ext_dur
            )
        } else {
            format!(",fps={fps:.3},format=yuv420p[{video_label}];")
        };
        graph.push_str(&format!(
            "[{input_id}:v:0]{download}trim=start={:.4}:duration={:.4},setpts=(PTS-STARTPTS)/{:.4},scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,{framing}{rotation},setsar=1,eq=brightness={:.4}:contrast={:.4}:saturation={:.4},{balance}{curves}{lut}{effect_filter}{title_filter}{video_tail}",
            trim_start, ext_dur * clip.speed, clip.speed, clip.brightness, clip.contrast, clip.saturation
        ));
        if asset.has_audio {
            let window = clip_audio_window(clip, clips, media, video_tracks, &effs);
            let effective_volume = if track_audio_audible(tracks, clip.track, video_tracks) {
                audible_volume(clip, tracks, master_volume)
            } else {
                0.0
            };
            let audio_fade = audio_junction_gain_filter(window.in_win, window.out_win);
            let delay = ((clip.start - window.h_in).max(0.0) * 1000.0) as u64;
            let audio_trim = trim_start + (ext_in - window.h_in) * clip.speed;
            let audio_dur = (clip.duration + window.h_in + window.h_out) * clip.speed;
            let pan = track_pan_filter(clip.track, tracks, true);
            graph.push_str(&format!("[{input_id}:a:0]atrim=start={:.4}:duration={:.4},asetpts=PTS-STARTPTS,{},aresample=48000,{EXPORT_STEREO_AUDIO},volume={:.4}{pan}{audio_fade},adelay={delay}|{delay}[{audio_label}];", audio_trim, audio_dur, atempo_chain(clip.speed), effective_volume));
            base_audio.push(audio_label.clone());
        }
        base_entries.push(BaseEntry {
            v: video_label,
            trans_from_prev,
            clip_end: Some(clip.end()),
        });
        timeline_end = clip.end();
        segment_id += 1;
    }

    let mut video_output_label: String;
    if base_entries.is_empty() {
        graph.push_str(&format!("color=c=black:s={width}x{height}:r={fps:.3}:d={duration:.4},format=yuv420p,setsar=1[vcat];anullsrc=r=48000:cl=stereo,atrim=duration={duration:.4}[acat];"));
        video_output_label = "vcat".to_owned();
    } else {
        let tail = (duration - timeline_end).max(0.0);
        if tail > 0.001 {
            let v = format!("gapv{segment_id}");
            graph.push_str(&format!("color=c=black:s={width}x{height}:r={fps:.3}:d={tail:.4},format=yuv420p,setsar=1[{v}];"));
            base_entries.push(BaseEntry {
                v,
                trans_from_prev: None,
                clip_end: None,
            });
        }
        // Видео базовой дорожки: xfade на переходах, concat на разрывах.
        // Окно перехода центрировано на стыке, поэтому суммарная длина
        // совпадает с номинальной длиной таймлайна.
        let mut cur = base_entries[0].v.clone();
        for (i, entry) in base_entries.iter().enumerate().skip(1) {
            if let Some((kind, half, cut)) = entry.trans_from_prev {
                let next_label = format!("vxf{i}");
                graph.push_str(&format!(
                    "[{cur}][{}]xfade=transition={}:duration={:.4}:offset={:.4},format=yuv420p,setsar=1[{next_label}];",
                    entry.v,
                    kind.ffmpeg_name(),
                    2.0 * half,
                    (cut - half).max(0.0)
                ));
                cur = next_label;
            } else {
                let next_label = format!("vcat{i}");
                graph.push_str(&format!(
                    "[{cur}][{}]concat=n=2:v=1,format=yuv420p,setsar=1[{next_label}];",
                    entry.v
                ));
                cur = next_label;
            }
        }
        video_output_label = cur;
        // Звук базовой дорожки: сегменты с ручками расставлены adelay и
        // суммируются amix (окна гейнов уже применены по сегментам).
        graph.push_str(&format!(
            "anullsrc=r=48000:cl=stereo,atrim=duration={duration:.4}[abase];"
        ));
        let mut audio_labels = String::from("[abase]");
        for label in &base_audio {
            audio_labels.push_str(&format!("[{label}]"));
        }
        graph.push_str(&format!(
            "{audio_labels}amix=inputs={}:duration=longest:dropout_transition=0:normalize=0,atrim=duration={duration:.4}[acat];",
            base_audio.len() + 1
        ));
    }
    let overlay_video_clips: Vec<Clip> =
        select_overlay_video_clips(clips, media, video_tracks, duration, tracks)
            .into_iter()
            .flat_map(expand_transform_keyframe_clips)
            .collect();
    // Оверлейные дорожки: цепочка на каждую дорожку (xfade на стыках,
    // прозрачные сегменты на разрывах), затем цепочка поверх видео.
    {
        struct OvEntry {
            v: String,
            trans_from_prev: Option<(TransitionKind, f64, f64)>,
            clip_end: Option<f64>,
            ext_start: f64,
            ext_end: f64,
        }
        let mut overlay_tracks: Vec<usize> =
            overlay_video_clips.iter().map(|clip| clip.track).collect();
        overlay_tracks.sort_unstable();
        overlay_tracks.dedup();
        let mut ov_id = 0usize;
        for track in overlay_tracks {
            let track_clips: Vec<&Clip> = overlay_video_clips
                .iter()
                .filter(|clip| clip.track == track)
                .collect();
            let mut entries: Vec<OvEntry> = Vec::new();
            let mut prev_end: Option<f64> = None;
            for clip in &track_clips {
                let asset = media
                    .iter()
                    .find(|asset| asset.id == clip.media_id && asset.has_video)
                    .ok_or("Видеофайл на верхней дорожке не найден.")?;
                let seg = ov_id;
                ov_id += 1;
                let eff_in = effs
                    .iter()
                    .find(|e| e.right_id == clip.id && e.track == track)
                    .copied();
                let eff_out = effs
                    .iter()
                    .find(|e| e.left_id == clip.id && e.track == track)
                    .copied();
                let contiguous = prev_end.map_or(false, |end| (end - clip.start).abs() <= 0.02)
                    && entries
                        .last()
                        .map_or(false, |entry| entry.clip_end.is_some());
                let trans_from_prev = if contiguous {
                    eff_in.map(|e| (e.kind, e.half, e.cut))
                } else {
                    None
                };
                let ext_in = trans_from_prev.map(|(_, half, _)| half).unwrap_or(0.0);
                let ext_out = eff_out.map(|e| e.half).unwrap_or(0.0);
                let ext_start = (clip.start - ext_in).max(0.0);
                let ext_end = (clip.end() + ext_out).min(duration);
                if ext_end - ext_start <= 0.001 {
                    prev_end = Some(clip.end());
                    continue;
                }
                if let Some(end) = prev_end {
                    let gap = ext_start - end;
                    if gap > 0.001 && trans_from_prev.is_none() {
                        let v = format!("ovgap{seg}");
                        graph.push_str(&format!(
                            "color=c=black@0.0:s={width}x{height}:r={fps:.3}:d={gap:.4},format=yuva420p,setsar=1[{v}];"
                        ));
                        entries.push(OvEntry {
                            v,
                            trans_from_prev: None,
                            clip_end: None,
                            ext_start: end,
                            ext_end: end + gap,
                        });
                    }
                }
                let speed = clip.speed.clamp(0.25, 4.0);
                let source_start = clip.source_in + (ext_start - clip.start) * speed;
                let source_duration = (ext_end - ext_start) * speed;
                let input_id = input_count;
                input_count += 1;
                let trim_start = push_export_input(&mut args, &asset.path, source_start);
                let scale = clip.scale.clamp(0.05, 4.0);
                let scaled_width = ((width as f64 * scale / 2.0).round() as u32 * 2).max(2);
                let scaled_height = ((height as f64 * scale / 2.0).round() as u32 * 2).max(2);
                let has_transform = clip.rotation.abs() > 0.01
                    || clip.transform_x.abs() > 0.01
                    || clip.transform_y.abs() > 0.01;
                let framing = if has_transform {
                    format!(
                        "scale={scaled_width}:{scaled_height}:force_original_aspect_ratio=decrease"
                    )
                } else if scale > 1.0 {
                    format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio=increase,crop={width}:{height}")
                } else {
                    format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black@0")
                };
                let balance = format!(
                    "colorbalance=rs={:.4}:gs={:.4}:bs={:.4}:rm={:.4}:gm={:.4}:bm={:.4}:rh={:.4}:gh={:.4}:bh={:.4}",
                    clip.lift[0], clip.lift[1], clip.lift[2], clip.gamma[0], clip.gamma[1], clip.gamma[2], clip.gain[0], clip.gain[1], clip.gain[2]
                );
                let curves = color_curves_filter(clip);
                let lut = clip_lut_chain(
                    clip,
                    &format!("ov{seg}o"),
                    &format!("ov{seg}l"),
                    &format!("ov{seg}m"),
                );
                let download = if use_vaapi && !asset.is_image {
                    "hwdownload,format=nv12,"
                } else {
                    ""
                };
                let rotation = if has_transform {
                    transform_block(
                        width,
                        height,
                        clip.rotation,
                        transform_offset_px(
                            clip.transform_x,
                            width as f64,
                            TRANSFORM_REFERENCE_WIDTH,
                        ),
                        transform_offset_px(
                            clip.transform_y,
                            height as f64,
                            TRANSFORM_REFERENCE_HEIGHT,
                        ),
                    )
                } else {
                    String::new()
                };
                let effect_filter = clip.effect.ffmpeg_filter(clip.effect_intensity);
                let title_filter = if clip.title.trim().is_empty() {
                    String::new()
                } else {
                    let title_path = unique_title_temp_path("kadrix-title-overlay", seg);
                    std::fs::write(&title_path, clip.title.as_bytes())
                        .map_err(|error| format!("не удалось создать файл титра: {error}"))?;
                    temp_files.0.push(title_path.clone());
                    let path = escape_filter_path(&title_path.to_string_lossy());
                    let beats = clip_beats_local(clip, &asset.path);
                    title_chain(
                        &path,
                        &resolved_title_font_prefix(clip),
                        clip,
                        height,
                        clip.start - ext_start,
                        &beats,
                    )
                };
                let opacity_filter = if clip.opacity < 0.999 {
                    format!(",colorchannelmixer=aa={:.4}", clip.opacity.clamp(0.0, 1.0))
                } else {
                    String::new()
                };
                let label = format!("video_overlay{seg}");
                graph.push_str(&format!(
                    "[{input_id}:v:0]{download}trim=start={trim_start:.4}:duration={source_duration:.4},setpts=(PTS-STARTPTS)/{speed:.4},format=rgba{opacity_filter},{framing}{rotation},setsar=1,eq=brightness={:.4}:contrast={:.4}:saturation={:.4},{balance}{curves}{lut}{effect_filter}{title_filter},fps={fps:.3},format=yuva420p[{label}];",
                    clip.brightness, clip.contrast, clip.saturation
                ));
                entries.push(OvEntry {
                    v: label,
                    trans_from_prev,
                    clip_end: Some(clip.end()),
                    ext_start,
                    ext_end,
                });
                prev_end = Some(clip.end());
            }
            if entries.is_empty() {
                continue;
            }
            let chain_start = entries
                .iter()
                .map(|entry| entry.ext_start)
                .fold(f64::INFINITY, f64::min);
            let chain_end = entries
                .last()
                .map(|entry| entry.ext_end)
                .unwrap_or(chain_start);
            let mut cur = entries[0].v.clone();
            for (i, entry) in entries.iter().enumerate().skip(1) {
                if let Some((kind, half, cut)) = entry.trans_from_prev {
                    let next_label = format!("ovxf{track}_{i}");
                    graph.push_str(&format!(
                        "[{cur}][{}]xfade=transition={}:duration={:.4}:offset={:.4},format=yuva420p,setsar=1[{next_label}];",
                        entry.v,
                        kind.ffmpeg_name(),
                        2.0 * half,
                        (cut - half - chain_start).max(0.0)
                    ));
                    cur = next_label;
                } else {
                    let next_label = format!("ovcat{track}_{i}");
                    graph.push_str(&format!(
                        "[{cur}][{}]concat=n=2:v=1,format=yuva420p,setsar=1[{next_label}];",
                        entry.v
                    ));
                    cur = next_label;
                }
            }
            let overlay_label = format!("video_overlay_track{track}");
            let next_video_label = format!("video_composite_track{track}");
            graph.push_str(&format!(
                "[{cur}]setpts=PTS-STARTPTS+{chain_start:.4}/TB,format=yuva420p[{overlay_label}];[{video_output_label}][{overlay_label}]overlay=x=0:y=0:eof_action=pass:shortest=0:repeatlast=0:enable='between(t,{chain_start:.4},{chain_end:.4})'[{next_video_label}];"
            ));
            video_output_label = next_video_label;
        }
    }

    let overlay_clips: Vec<&Clip> = clips
        .iter()
        .filter(|clip| {
            clip.track > 0
                && clip.start < duration
                && track_audio_audible(tracks, clip.track, video_tracks)
                && media
                    .iter()
                    .any(|asset| asset.id == clip.media_id && asset.has_audio)
        })
        .collect();
    let mut overlay_labels = Vec::new();
    for (n, clip) in overlay_clips.iter().enumerate() {
        let asset = media
            .iter()
            .find(|asset| asset.id == clip.media_id && asset.has_audio)
            .ok_or("Аудиоисточник не найден.")?;
        let input_id = input_count;
        input_count += 1;
        let window = clip_audio_window(clip, clips, media, video_tracks, &effs);
        let trim_start = push_export_input(
            &mut args,
            &asset.path,
            clip.source_in - window.h_in * clip.speed.clamp(0.25, 4.0),
        );
        let label = format!("mix{n}");
        let speed = atempo_chain(clip.speed);
        let overlay_volume = audible_volume(clip, tracks, master_volume);
        let (h_in, h_out, partner_fade) =
            export_partner_audio_fade(clip, clips, media, video_tracks, &effs);
        let ext_start = (clip.start - h_in).max(0.0);
        let delay = (ext_start * 1000.0) as u64;
        let pan = track_pan_filter(clip.track, tracks, true);
        graph.push_str(&format!("[{input_id}:a:0]atrim=start={:.4}:duration={:.4},asetpts=PTS-STARTPTS,{speed},aresample=48000,{EXPORT_STEREO_AUDIO},volume={:.4}{pan}{partner_fade},adelay={delay}|{delay},apad,atrim=duration={duration:.4}[{label}];", trim_start, (clip.duration + h_in + h_out) * clip.speed, overlay_volume));
        overlay_labels.push(format!("[{label}]"));
    }

    if overlay_labels.is_empty() {
        graph.push_str("[acat]anull,alimiter=limit=0.89[aout]");
    } else {
        graph.push_str(&format!(
            "[acat]{}amix=inputs={}:duration=first:dropout_transition=0:normalize=0,alimiter=limit=0.89[aout]",
            overlay_labels.concat(),
            overlay_labels.len() + 1
        ));
    }
    let video_map_label = if use_vaapi {
        graph.push_str(&format!(
            "[{video_output_label}]format=nv12,hwupload[vout];"
        ));
        "vout".to_owned()
    } else {
        video_output_label.clone()
    };
    let mut output_args: Vec<String> = vec![
        "-filter_complex".into(),
        graph,
        "-map".into(),
        format!("[{video_map_label}]"),
        "-map".into(),
        "[aout]".into(),
        "-c:v".into(),
    ];
    output_args.extend(export_video_encoder_args(use_vaapi, profile));
    output_args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "192k".into(),
        "-movflags".into(),
        "+faststart".into(),
        staged_destination.to_string_lossy().into_owned(),
    ]);
    args.extend(output_args);
    if cancel.load(Ordering::Acquire) {
        return Err("Рендер отменён.".into());
    }
    let spawned = Command::new("ffmpeg")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn();
    let mut status = None;
    let mut launch_error = None;
    let mut error_log = String::new();
    match spawned {
        Ok(mut child) => {
            let stderr = child.stderr.take();
            let stderr_reader = {
                let progress = progress.clone();
                let progress_duration = duration;
                thread::spawn(move || {
                    let Some(mut stderr) = stderr else {
                        return String::new();
                    };
                    let mut kept = Vec::with_capacity(64 * 1024);
                    let mut pending = String::new();
                    let mut buffer = [0_u8; 4096];
                    loop {
                        match stderr.read(&mut buffer) {
                            Ok(0) | Err(_) => break,
                            Ok(count) => {
                                let chunk = &buffer[..count];
                                let remaining = (64_usize * 1024).saturating_sub(kept.len());
                                kept.extend_from_slice(&chunk[..count.min(remaining)]);
                                pending.push_str(&String::from_utf8_lossy(chunk));
                                if let Some(last_nl) = pending.rfind('\n') {
                                    for line in pending[..=last_nl].lines() {
                                        if let Some(ms) = ffmpeg_progress_ms(line) {
                                            progress(export_progress_fraction(
                                                ms,
                                                progress_duration,
                                            ));
                                        }
                                    }
                                    pending.drain(..=last_nl);
                                }
                            }
                        }
                    }
                    String::from_utf8_lossy(&kept).into_owned()
                })
            };
            let child_id = child.id();
            match process_slot.lock() {
                Ok(mut active) => *active = Some(child),
                Err(_) => {
                    let mut child = child;
                    let _ = child.kill();
                    let _ = child.wait();
                    launch_error = Some("не удалось сохранить дескриптор процесса рендера".into());
                }
            }
            if launch_error.is_none() {
                loop {
                    if cancel.load(Ordering::Acquire) {
                        if let Ok(mut active) = process_slot.lock() {
                            if let Some(mut child) = active.take() {
                                let _ = child.kill();
                                let _ = child.wait();
                            }
                        }
                        break;
                    }
                    let result = if let Ok(mut active) = process_slot.lock() {
                        match active.as_mut() {
                            Some(child) => child.try_wait(),
                            None => Ok(None),
                        }
                    } else {
                        Err(std::io::Error::other(
                            "не удалось проверить процесс рендера",
                        ))
                    };
                    match result {
                        Ok(Some(exit)) => {
                            status = Some(exit);
                            if let Ok(mut active) = process_slot.lock() {
                                active.take();
                            }
                            break;
                        }
                        Ok(None) => thread::sleep(Duration::from_millis(80)),
                        Err(error) => {
                            launch_error = Some(error.to_string());
                            if let Ok(mut active) = process_slot.lock() {
                                if let Some(mut child) = active.take() {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                }
                            }
                            break;
                        }
                    }
                }
            }
            error_log = stderr_reader.join().unwrap_or_default();
            if let Ok(mut active) = process_slot.lock() {
                if active.as_ref().map(Child::id) == Some(child_id) {
                    if let Some(mut child) = active.take() {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                }
            }
        }
        Err(error) => launch_error = Some(error.to_string()),
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Экспорт отменён; предыдущий файл не изменён.".into());
    }
    if let Some(error) = launch_error {
        return Err(format!("не удалось выполнить ffmpeg: {error}"));
    }
    if !status.map(|exit| exit.success()).unwrap_or(false) {
        return Err(format!(
            "экспорт ffmpeg завершился с ошибкой: {}",
            error_log.trim()
        ));
    }
    publish_export_file(&staged_destination, destination).map_err(|error| {
        format!("экспорт создан, но не удалось безопасно заменить итоговый файл: {error}")
    })?;
    Ok(format!(
        "Экспорт завершён: {} · {}×{} · {} FPS",
        destination.display(),
        width,
        height,
        fps
    ))
}
