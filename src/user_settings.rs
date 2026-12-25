use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutBinding {
    pub command: String,
    pub key: String,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub alt: bool,
}

impl ShortcutBinding {
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        parts.push(display_key(&self.key));
        parts.join("+")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedShortcutPreset {
    pub name: String,
    pub bindings: Vec<ShortcutBinding>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EditorSettings {
    #[serde(default = "legacy_settings_version")]
    pub version: u32,
    #[serde(default = "default_media_panel")]
    pub show_media_panel: bool,
    #[serde(default = "default_inspector")]
    pub show_inspector: bool,
    #[serde(default = "default_single_viewer")]
    pub single_viewer: bool,
    #[serde(default = "default_swap_side_panels")]
    pub swap_side_panels: bool,
    #[serde(default)]
    pub dock_layout_json: Option<String>,
    // Поля timeline_height/track_height удалены в Этапе 5: высоту
    // таймлайна задаёт раскладка дока, а дорожки — video/audio ниже.
    // Старые файлы настроек с этими полями загружаются (serde
    // игнорирует неизвестные поля), значение не используется.
    /// Высоты дорожек таймлайна по типам (Stage 4): видео и аудио отдельно.
    #[serde(default = "default_video_track_height")]
    pub video_track_height: f32,
    #[serde(default = "default_audio_track_height")]
    pub audio_track_height: f32,
    /// Показывать безопасные зоны (действие 95% / текст 90% / центр) на вьюверах.
    #[serde(default)]
    pub show_safe_zones: bool,
    #[serde(default = "default_media_width")]
    pub media_width: f32,
    #[serde(default = "default_inspector_width")]
    pub inspector_width: f32,
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    /// Язык интерфейса: "ru" (по умолчанию) или "en" (модуль i18n).
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_preview_quality")]
    pub preview_quality: String,
    #[serde(default = "default_workspace")]
    pub active_workspace: String,
    #[serde(default = "default_preset_name")]
    pub active_shortcut_preset: String,
    #[serde(default = "nexora_shortcuts")]
    pub shortcuts: Vec<ShortcutBinding>,
    #[serde(default)]
    pub custom_shortcut_presets: Vec<NamedShortcutPreset>,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            version: settings_version(),
            show_media_panel: true,
            show_inspector: true,
            single_viewer: true,
            swap_side_panels: default_swap_side_panels(),
            dock_layout_json: None,
            video_track_height: default_video_track_height(),
            audio_track_height: default_audio_track_height(),
            show_safe_zones: false,
            media_width: default_media_width(),
            inspector_width: default_inspector_width(),
            ui_scale: default_ui_scale(),
            language: default_language(),
            preview_quality: default_preview_quality(),
            active_workspace: default_workspace(),
            active_shortcut_preset: default_preset_name(),
            shortcuts: nexora_shortcuts(),
            custom_shortcut_presets: Vec::new(),
        }
    }
}

impl EditorSettings {
    pub fn reset_layout(&mut self) {
        self.show_media_panel = true;
        self.show_inspector = true;
        self.single_viewer = true;
        self.swap_side_panels = default_swap_side_panels();
        self.dock_layout_json = None;
        self.video_track_height = default_video_track_height();
        self.audio_track_height = default_audio_track_height();
        self.show_safe_zones = false;
        self.media_width = default_media_width();
        self.inspector_width = default_inspector_width();
        self.ui_scale = default_ui_scale();
        self.preview_quality = default_preview_quality();
    }
}

#[derive(Clone, Copy)]
pub struct ShortcutCommand {
    pub id: &'static str,
    pub label: &'static str,
    pub category: &'static str,
    pub context: &'static str,
}

pub const SHORTCUT_COMMANDS: &[ShortcutCommand] = &[
    ShortcutCommand {
        id: "save_project",
        label: "Сохранить проект",
        category: "Проект",
        context: "Общее",
    },
    ShortcutCommand {
        id: "import_media",
        label: "Импортировать медиа",
        category: "Медиа",
        context: "Общее",
    },
    ShortcutCommand {
        id: "play_pause",
        label: "Воспроизведение / пауза",
        category: "Воспроизведение",
        context: "Общее",
    },
    ShortcutCommand {
        id: "frame_back",
        label: "На кадр назад",
        category: "Воспроизведение",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "frame_forward",
        label: "На кадр вперёд",
        category: "Воспроизведение",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "shuttle_reverse",
        label: "Шаттл назад (J)",
        category: "Воспроизведение",
        context: "Общее",
    },
    ShortcutCommand {
        id: "shuttle_stop",
        label: "Стоп шаттла (K)",
        category: "Воспроизведение",
        context: "Общее",
    },
    ShortcutCommand {
        id: "shuttle_forward",
        label: "Шаттл вперёд (L)",
        category: "Воспроизведение",
        context: "Общее",
    },
    ShortcutCommand {
        id: "toggle_safe_zones",
        label: "Безопасные зоны вьювера",
        category: "Воспроизведение",
        context: "Общее",
    },
    ShortcutCommand {
        id: "timeline_start",
        label: "В начало таймлайна",
        category: "Воспроизведение",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "timeline_end",
        label: "В конец таймлайна",
        category: "Воспроизведение",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "split_clip",
        label: "Разрезать выбранный клип",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "delete_clip",
        label: "Удалить выбранный клип",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "ripple_delete",
        label: "Удалить со сдвигом (Ripple)",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "undo",
        label: "Отменить действие",
        category: "Правка",
        context: "Общее",
    },
    ShortcutCommand {
        id: "redo",
        label: "Повторить действие",
        category: "Правка",
        context: "Общее",
    },
    ShortcutCommand {
        id: "toggle_snap",
        label: "Включить / выключить привязку",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "add_marker",
        label: "Добавить маркер",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "trim_start",
        label: "Обрезать начало у курсора",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "trim_end",
        label: "Обрезать конец у курсора",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "zoom_in",
        label: "Увеличить таймлайн",
        category: "Вид",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "zoom_out",
        label: "Уменьшить таймлайн",
        category: "Вид",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "fit_timeline",
        label: "Вписать таймлайн в окно",
        category: "Вид",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "edit_mode_insert",
        label: "Режим размещения Insert",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "edit_mode_overwrite",
        label: "Режим размещения Overwrite",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "tool_selection",
        label: "Инструмент «Выбор»",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "tool_roll",
        label: "Инструмент Roll",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "tool_slip",
        label: "Инструмент Slip",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "tool_slide",
        label: "Инструмент Slide",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "tool_hand",
        label: "Инструмент «Рука» (вид таймлайна)",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "tool_zoom",
        label: "Инструмент «Масштаб» (зум диапазона)",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "roll_prev",
        label: "Roll на кадр назад",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "roll_next",
        label: "Roll на кадр вперёд",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "slip_prev",
        label: "Slip на кадр назад",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "slip_next",
        label: "Slip на кадр вперёд",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "slide_prev",
        label: "Slide на кадр назад",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "slide_next",
        label: "Slide на кадр вперёд",
        category: "Таймлайн",
        context: "Таймлайн",
    },
    ShortcutCommand {
        id: "mark_in",
        label: "Установить In источника",
        category: "Медиа",
        context: "Источник",
    },
    ShortcutCommand {
        id: "mark_out",
        label: "Установить Out источника",
        category: "Медиа",
        context: "Источник",
    },
];
impl ShortcutCommand {
    /// Локализованная подпись команды (ключ каталога `sc.<id>`;
    /// прежнее русское поле `label` — запасной вариант и текст
    /// для поиска на обоих языках).
    pub fn label_for(&self, lang: crate::i18n::Lang) -> &'static str {
        match self.id {
            "save_project" => crate::i18n::tr(lang, "sc.save_project"),
            "import_media" => crate::i18n::tr(lang, "sc.import_media"),
            "play_pause" => crate::i18n::tr(lang, "sc.play_pause"),
            "frame_back" => crate::i18n::tr(lang, "sc.frame_back"),
            "frame_forward" => crate::i18n::tr(lang, "sc.frame_forward"),
            "shuttle_reverse" => crate::i18n::tr(lang, "sc.shuttle_reverse"),
            "shuttle_stop" => crate::i18n::tr(lang, "sc.shuttle_stop"),
            "shuttle_forward" => crate::i18n::tr(lang, "sc.shuttle_forward"),
            "toggle_safe_zones" => crate::i18n::tr(lang, "sc.toggle_safe_zones"),
            "timeline_start" => crate::i18n::tr(lang, "sc.timeline_start"),
            "timeline_end" => crate::i18n::tr(lang, "sc.timeline_end"),
            "split_clip" => crate::i18n::tr(lang, "sc.split_clip"),
            "delete_clip" => crate::i18n::tr(lang, "sc.delete_clip"),
            "ripple_delete" => crate::i18n::tr(lang, "sc.ripple_delete"),
            "undo" => crate::i18n::tr(lang, "sc.undo"),
            "redo" => crate::i18n::tr(lang, "sc.redo"),
            "toggle_snap" => crate::i18n::tr(lang, "sc.toggle_snap"),
            "add_marker" => crate::i18n::tr(lang, "sc.add_marker"),
            "trim_start" => crate::i18n::tr(lang, "sc.trim_start"),
            "trim_end" => crate::i18n::tr(lang, "sc.trim_end"),
            "zoom_in" => crate::i18n::tr(lang, "sc.zoom_in"),
            "zoom_out" => crate::i18n::tr(lang, "sc.zoom_out"),
            "fit_timeline" => crate::i18n::tr(lang, "sc.fit_timeline"),
            "edit_mode_insert" => crate::i18n::tr(lang, "sc.edit_mode_insert"),
            "edit_mode_overwrite" => crate::i18n::tr(lang, "sc.edit_mode_overwrite"),
            "tool_selection" => crate::i18n::tr(lang, "sc.tool_selection"),
            "tool_roll" => crate::i18n::tr(lang, "sc.tool_roll"),
            "tool_slip" => crate::i18n::tr(lang, "sc.tool_slip"),
            "tool_slide" => crate::i18n::tr(lang, "sc.tool_slide"),
            "tool_hand" => crate::i18n::tr(lang, "sc.tool_hand"),
            "tool_zoom" => crate::i18n::tr(lang, "sc.tool_zoom"),
            "roll_prev" => crate::i18n::tr(lang, "sc.roll_prev"),
            "roll_next" => crate::i18n::tr(lang, "sc.roll_next"),
            "slip_prev" => crate::i18n::tr(lang, "sc.slip_prev"),
            "slip_next" => crate::i18n::tr(lang, "sc.slip_next"),
            "slide_prev" => crate::i18n::tr(lang, "sc.slide_prev"),
            "slide_next" => crate::i18n::tr(lang, "sc.slide_next"),
            "mark_in" => crate::i18n::tr(lang, "sc.mark_in"),
            "mark_out" => crate::i18n::tr(lang, "sc.mark_out"),
            _ => self.label,
        }
    }

    /// Локализованная категория команды (ключи `sc.cat_*`).
    pub fn category_for(&self, lang: crate::i18n::Lang) -> &'static str {
        match self.category {
            "Проект" => crate::i18n::tr(lang, "sc.cat_project"),
            "Медиа" => crate::i18n::tr(lang, "sc.cat_media"),
            "Воспроизведение" => crate::i18n::tr(lang, "sc.cat_playback"),
            "Таймлайн" => crate::i18n::tr(lang, "sc.cat_timeline"),
            "Правка" => crate::i18n::tr(lang, "sc.cat_edit"),
            "Вид" => crate::i18n::tr(lang, "sc.cat_view"),
            other => other,
        }
    }

    /// Локализованный контекст команды (ключи `sc.ctx_*`).
    pub fn context_for(&self, lang: crate::i18n::Lang) -> &'static str {
        match self.context {
            "Общее" => crate::i18n::tr(lang, "sc.ctx_general"),
            "Таймлайн" => crate::i18n::tr(lang, "sc.ctx_timeline"),
            "Источник" => crate::i18n::tr(lang, "sc.ctx_source"),
            other => other,
        }
    }
}


pub fn command(id: &str) -> Option<&'static ShortcutCommand> {
    SHORTCUT_COMMANDS.iter().find(|command| command.id == id)
}

pub fn dispatch_allowed(text_input_focused: bool, modal_open: bool) -> bool {
    !text_input_focused && !modal_open
}

pub fn binding_matches(
    binding: &ShortcutBinding,
    key: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> bool {
    binding.key == key && binding.ctrl == ctrl && binding.shift == shift && binding.alt == alt
}

pub fn nexora_shortcuts() -> Vec<ShortcutBinding> {
    bindings_from(&[
        ("save_project", "S", true, false, false),
        ("import_media", "I", true, false, false),
        ("play_pause", "Space", false, false, false),
        ("frame_back", "ArrowLeft", false, false, false),
        ("frame_forward", "ArrowRight", false, false, false),
        ("shuttle_reverse", "J", false, false, false),
        ("shuttle_stop", "K", false, false, false),
        ("shuttle_forward", "L", false, false, false),
        ("toggle_safe_zones", "S", false, true, false),
        ("timeline_start", "Home", false, false, false),
        ("timeline_end", "End", false, false, false),
        ("split_clip", "S", false, false, false),
        ("delete_clip", "Delete", false, false, false),
        ("ripple_delete", "Delete", false, true, false),
        ("undo", "Z", true, false, false),
        ("redo", "Z", true, true, false),
        ("toggle_snap", "N", false, false, false),
        ("add_marker", "M", false, false, false),
        ("trim_start", "Q", false, false, false),
        ("trim_end", "W", false, false, false),
        ("zoom_in", "Plus", false, false, false),
        ("zoom_out", "Minus", false, false, false),
        ("mark_in", "I", false, false, false),
        ("mark_out", "O", false, false, false),
        ("fit_timeline", "Z", false, true, false),
        ("edit_mode_insert", "F9", false, false, false),
        ("edit_mode_overwrite", "F10", false, false, false),
        ("tool_selection", "V", false, false, false),
        ("tool_roll", "R", false, false, false),
        ("tool_slip", "Y", false, false, false),
        ("tool_slide", "T", false, false, false),
        ("tool_hand", "H", false, false, false),
        ("tool_zoom", "Z", false, false, false),
        ("roll_prev", "ArrowLeft", false, false, true),
        ("roll_next", "ArrowRight", false, false, true),
        ("slip_prev", "ArrowLeft", true, false, false),
        ("slip_next", "ArrowRight", true, false, false),
        ("slide_prev", "ArrowLeft", false, true, false),
        ("slide_next", "ArrowRight", false, true, false),
    ])
}

pub fn davinci_inspired_shortcuts() -> Vec<ShortcutBinding> {
    let mut bindings = nexora_shortcuts();
    if let Some(binding) = bindings
        .iter_mut()
        .find(|binding| binding.command == "split_clip")
    {
        binding.key = "B".into();
    }
    bindings
}

fn bindings_from(items: &[(&str, &str, bool, bool, bool)]) -> Vec<ShortcutBinding> {
    items
        .iter()
        .map(|(command, key, ctrl, shift, alt)| ShortcutBinding {
            command: (*command).into(),
            key: (*key).into(),
            ctrl: *ctrl,
            shift: *shift,
            alt: *alt,
        })
        .collect()
}

pub fn find_conflicts(
    bindings: &[ShortcutBinding],
    candidate: &ShortcutBinding,
    except_index: Option<usize>,
) -> Vec<usize> {
    bindings
        .iter()
        .enumerate()
        .filter_map(|(index, existing)| {
            if Some(index) == except_index || existing.command == candidate.command {
                return None;
            }
            let same_key = existing.key == candidate.key
                && existing.ctrl == candidate.ctrl
                && existing.shift == candidate.shift
                && existing.alt == candidate.alt;
            let contexts_overlap = match (
                command(&existing.command).map(|item| item.context),
                command(&candidate.command).map(|item| item.context),
            ) {
                (Some("Общее"), _) | (_, Some("Общее")) => true,
                (Some(left), Some(right)) => left == right,
                _ => true,
            };
            (same_key && contexts_overlap).then_some(index)
        })
        .collect()
}

pub fn display_key(key: &str) -> String {
    match key {
        "Space" => "Пробел".into(),
        "ArrowLeft" => "←".into(),
        "ArrowRight" => "→".into(),
        "ArrowUp" => "↑".into(),
        "ArrowDown" => "↓".into(),
        "Plus" => "+".into(),
        "Minus" => "−".into(),
        "Equals" => "=".into(),
        "Delete" => "Delete".into(),
        "Backspace" => "Backspace".into(),
        "Escape" => "Esc".into(),
        key => key.into(),
    }
}

pub fn settings_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("kadrix-studio").join("editor-settings.json")
}

pub fn load(path: &Path) -> Result<EditorSettings, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let mut settings: EditorSettings = serde_json::from_slice(&bytes)
                .map_err(|error| format!("неверный файл настроек NexoraStudio: {error}"))?;
            // Новые команды (Insert/Overwrite, инструменты подрезки) добавляем
            // в существующие настройки, не трогая пользовательские биндинги.
            for default_binding in nexora_shortcuts() {
                if !settings
                    .shortcuts
                    .iter()
                    .any(|binding| binding.command == default_binding.command)
                {
                    settings.shortcuts.push(default_binding);
                }
            }
            if settings.version < settings_version() {
                // Old settings have no dock tree; preserve all existing preferences and workspace keys.
                settings.dock_layout_json = None;
                settings.version = settings_version();
            }
            Ok(settings)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(EditorSettings::default()),
        Err(error) => Err(format!(
            "не удалось прочитать настройки NexoraStudio: {error}"
        )),
    }
}

pub fn save(path: &Path, settings: &EditorSettings) -> Result<(), String> {
    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("не удалось создать папку настроек: {error}"))?;
    }
    let bytes = serde_json::to_vec_pretty(settings)
        .map_err(|error| format!("не удалось сериализовать настройки: {error}"))?;
    let temp = loop {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let name = format!(".nexora-settings-{}-{id}.tmp", std::process::id());
        let candidate = path.parent().unwrap_or_else(|| Path::new(".")).join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(&bytes)
                    .map_err(|error| format!("не удалось записать временные настройки: {error}"))?;
                file.sync_all().map_err(|error| {
                    format!("не удалось синхронизировать временные настройки: {error}")
                })?;
                break candidate;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "не удалось создать временный файл настроек: {error}"
                ))
            }
        }
    };
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("не удалось безопасно сохранить настройки: {error}"));
    }
    Ok(())
}

fn settings_version() -> u32 {
    2
}
fn legacy_settings_version() -> u32 {
    1
}
fn default_media_panel() -> bool {
    true
}
fn default_inspector() -> bool {
    true
}
/// Качество превью при воспроизведении: «auto» (полное на паузе, 1/2 в
/// игре), «full», «half», «quarter». Старые файлы настроек — «auto».
fn default_preview_quality() -> String {
    "auto".to_owned()
}

fn default_single_viewer() -> bool {
    true
}
fn default_swap_side_panels() -> bool {
    false
}
fn default_video_track_height() -> f32 {
    72.0
}
fn default_audio_track_height() -> f32 {
    56.0
}
fn default_media_width() -> f32 {
    360.0
}
fn default_inspector_width() -> f32 {
    340.0
}
fn default_language() -> String {
    "ru".to_owned()
}

fn default_ui_scale() -> f32 {
    1.0
}
fn default_workspace() -> String {
    "Montage".into()
}
fn default_preset_name() -> String {
    "NexoraStudio".into()
}

#[cfg(test)]
mod tests {
    use super::{
        binding_matches, davinci_inspired_shortcuts, dispatch_allowed, find_conflicts, load, save,
        EditorSettings, NamedShortcutPreset, ShortcutBinding,
    };
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_path() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "nexora-settings-test-{}-{}.json",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn inspired_preset_maps_blade_action_to_supported_split_command() {
        let bindings = davinci_inspired_shortcuts();
        let split = bindings
            .iter()
            .find(|binding| binding.command == "split_clip")
            .unwrap();
        assert_eq!(split.key, "B");
        assert!(bindings
            .iter()
            .any(|binding| binding.command == "fit_timeline"
                && binding.shift
                && binding.key == "Z"));
    }

    #[test]
    fn built_in_presets_have_no_conflicts_within_overlapping_contexts() {
        for bindings in [super::nexora_shortcuts(), davinci_inspired_shortcuts()] {
            for (index, binding) in bindings.iter().enumerate() {
                assert!(
                    find_conflicts(&bindings, binding, Some(index)).is_empty(),
                    "conflict for {}",
                    binding.command
                );
            }
        }
    }

    #[test]
    fn conflict_detection_respects_context_and_global_scope() {
        let source = ShortcutBinding {
            command: "mark_in".into(),
            key: "I".into(),
            ctrl: false,
            shift: false,
            alt: false,
        };
        let timeline = ShortcutBinding {
            command: "split_clip".into(),
            key: "I".into(),
            ctrl: false,
            shift: false,
            alt: false,
        };
        let save = ShortcutBinding {
            command: "save_project".into(),
            key: "I".into(),
            ctrl: false,
            shift: false,
            alt: false,
        };
        assert!(find_conflicts(std::slice::from_ref(&source), &timeline, None).is_empty());
        assert_eq!(
            find_conflicts(std::slice::from_ref(&source), &save, None),
            vec![0]
        );
    }

    #[test]
    fn partial_legacy_settings_keep_defaults_and_ignore_unknown_fields() {
        let settings: EditorSettings =
            serde_json::from_str(r#"{"ui_scale":1.15,"unrelated_old_setting":true}"#).unwrap();
        assert_eq!(settings.ui_scale, 1.15);
        assert!(settings.show_media_panel);
        assert!(settings.show_inspector);
        assert_eq!(settings.version, 1);
        assert!(!settings.shortcuts.is_empty());
    }

    #[test]
    fn dispatch_is_blocked_by_text_focus_or_modal_dialog() {
        assert!(dispatch_allowed(false, false));
        assert!(!dispatch_allowed(true, false));
        assert!(!dispatch_allowed(false, true));
        assert!(!dispatch_allowed(true, true));
    }

    #[test]
    fn binding_lookup_requires_exact_modifiers() {
        let binding = ShortcutBinding {
            command: "save_project".into(),
            key: "S".into(),
            ctrl: true,
            shift: false,
            alt: false,
        };
        assert!(binding_matches(&binding, "S", true, false, false));
        assert!(!binding_matches(&binding, "S", false, false, false));
        assert!(!binding_matches(&binding, "S", true, true, false));
    }

    #[test]
    fn legacy_shortcuts_gain_new_commands_without_losing_user_bindings() {
        let path = temp_path();
        std::fs::write(&path, r#"{"version":2,"shortcuts":[{"command":"save_project","key":"P","ctrl":true},{"command":"tool_roll","key":"G"}]}"#).unwrap();
        let loaded = load(&path).unwrap();
        let _ = std::fs::remove_file(path);
        // Пользовательские биндинги не перезаписываются...
        assert_eq!(
            loaded
                .shortcuts
                .iter()
                .find(|b| b.command == "save_project")
                .unwrap()
                .key,
            "P"
        );
        assert_eq!(
            loaded
                .shortcuts
                .iter()
                .find(|b| b.command == "tool_roll")
                .unwrap()
                .key,
            "G"
        );
        // ...а отсутствовавшие команды получают умолчания.
        for command in [
            "edit_mode_insert",
            "edit_mode_overwrite",
            "tool_selection",
            "tool_slip",
            "tool_slide",
            "roll_prev",
            "slip_next",
            "slide_prev",
        ] {
            assert!(
                loaded.shortcuts.iter().any(|b| b.command == command),
                "missing {command}"
            );
        }
        let roll_prev = loaded
            .shortcuts
            .iter()
            .find(|b| b.command == "roll_prev")
            .unwrap();
        assert!(roll_prev.alt && roll_prev.key == "ArrowLeft");
    }

    #[test]
    fn resetting_layout_preserves_shortcuts_and_user_presets() {
        let mut settings = EditorSettings::default();
        settings.show_inspector = false;
        settings.swap_side_panels = true;
        settings.dock_layout_json = Some("{\"custom\":true}".into());
        settings.video_track_height = 48.0;
        settings.ui_scale = 1.3;
        settings.active_workspace = "Color".into();
        settings.shortcuts[0].key = "F".into();
        settings.reset_layout();
        assert!(settings.show_media_panel && settings.show_inspector);
        assert!(!settings.swap_side_panels);
        assert!(settings.dock_layout_json.is_none());
        assert_eq!(settings.video_track_height, 72.0);
        assert_eq!(settings.ui_scale, 1.0);
        assert_eq!(settings.active_workspace, "Color");
        assert_eq!(settings.shortcuts[0].key, "F");
    }

    #[test]
    fn single_viewer_defaults_on_but_saved_choice_wins() {
        assert!(EditorSettings::default().single_viewer);
        let mut reset = EditorSettings {
            single_viewer: false,
            ..EditorSettings::default()
        };
        reset.reset_layout();
        assert!(reset.single_viewer);
        // Файл без поля single_viewer (старые настройки) -> новый default.
        let path = temp_path();
        std::fs::write(&path, r#"{"version":1,"active_workspace":"Edit"}"#).unwrap();
        let loaded = load(&path).unwrap();
        assert!(loaded.single_viewer);
        let _ = std::fs::remove_file(path);
        // Явно сохранённый выбор «два монитора» НЕ перезаписывается.
        let path = temp_path();
        std::fs::write(&path, r#"{"version":2,"single_viewer":false}"#).unwrap();
        let loaded = load(&path).unwrap();
        assert!(!loaded.single_viewer);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn docking_migration_preserves_legacy_workspace_and_user_preferences() {
        let path = temp_path();
        std::fs::write(&path, r#"{"version":1,"active_workspace":"Media","single_viewer":false,"show_media_panel":false,"show_inspector":false,"ui_scale":1.2,"timeline_height":330.0,"media_width":310.0,"inspector_width":320.0,"shortcuts":[{"command":"save_project","key":"P","ctrl":true}],"custom_shortcut_presets":[{"name":"Mine","bindings":[{"command":"save_project","key":"P","ctrl":true}]}]}"#).unwrap();
        let settings = load(&path).unwrap();
        let _ = std::fs::remove_file(path);
        assert_eq!(settings.version, 2);
        assert_eq!(settings.active_workspace, "Media");
        assert!(!settings.single_viewer);
        assert!(!settings.show_media_panel);
        assert!(!settings.show_inspector);
        assert_eq!(settings.ui_scale, 1.2);
        assert_eq!(settings.media_width, 310.0);
        assert_eq!(settings.inspector_width, 320.0);
        assert_eq!(settings.shortcuts[0].key, "P");
        assert_eq!(settings.custom_shortcut_presets[0].name, "Mine");
        assert!(settings.dock_layout_json.is_none());
    }

    #[test]
    fn legacy_files_with_removed_fields_still_load() {
        // Этап 5: в легаси-файлах лежат удалённые timeline_height/
        // track_height — загрузка игнорирует неизвестные поля и
        // подставляет текущие значения по типам дорожек (72/56).
        let legacy_path = temp_path();
        std::fs::write(
            &legacy_path,
            r#"{"version":1,"timeline_height":310.0,"track_height":48.0}"#,
        )
        .unwrap();
        let legacy = load(&legacy_path).unwrap();
        let _ = std::fs::remove_file(&legacy_path);
        assert_eq!(legacy.ui_scale, 1.0);
        assert_eq!(legacy.video_track_height, 72.0);
        assert_eq!(legacy.audio_track_height, 56.0);

        let path = temp_path();
        let mut settings = EditorSettings::default();
        assert_eq!(legacy.video_track_height, 72.0);
        assert_eq!(legacy.audio_track_height, 56.0);
        settings.video_track_height = 92.0;
        settings.audio_track_height = 68.0;
        save(&path, &settings).unwrap();
        let loaded = load(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(loaded.video_track_height, 92.0);
        assert_eq!(loaded.audio_track_height, 68.0);
    }

    #[test]
    fn settings_and_named_presets_round_trip_without_touching_source_projects() {
        let path = temp_path();
        let mut settings = EditorSettings::default();
        settings.ui_scale = 1.2;
        settings.show_media_panel = false;
        settings.single_viewer = true;
        settings.video_track_height = 88.0;
        settings.media_width = 340.0;
        settings.inspector_width = 315.0;
        settings.active_workspace = "Color".into();
        settings.active_shortcut_preset = "Мой набор".into();
        settings.custom_shortcut_presets.push(NamedShortcutPreset {
            name: "Мой набор".into(),
            bindings: davinci_inspired_shortcuts(),
        });
        save(&path, &settings).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.ui_scale, 1.2);
        assert!(!loaded.show_media_panel);
        assert!(loaded.single_viewer);
        assert_eq!(loaded.video_track_height, 88.0);
        assert_eq!(loaded.media_width, 340.0);
        assert_eq!(loaded.inspector_width, 315.0);
        assert_eq!(loaded.active_workspace, "Color");
        assert_eq!(loaded.active_shortcut_preset, "Мой набор");
        assert_eq!(loaded.custom_shortcut_presets[0].name, "Мой набор");
        assert_eq!(loaded.shortcuts, settings.shortcuts);
        let _ = std::fs::remove_file(path);
    }
}
