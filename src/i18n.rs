//! Локализация интерфейса: каталог ключей (русский — опорный текст,
//! английский — перевод) и выбор языка из настроек редактора.
//! Строки с параметрами не хранятся в каталоге целиком: вызывающий
//! код собирает их из коротких фрагментов `format!` (порядок слов
//! в русском и английском в наших фразах совпадает).

/// Язык интерфейса.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    Ru,
    En,
}

impl Lang {
    /// Код из настроек ("ru"/"en"); неизвестный код — русский.
    pub fn from_code(code: &str) -> Lang {
        match code {
            "en" => Lang::En,
            _ => Lang::Ru,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::Ru => "ru",
            Lang::En => "en",
        }
    }
}

/// Перевод по ключу; неизвестный ключ возвращается как есть
/// (визуально заметная заглушка вместо паники).
pub fn tr(lang: Lang, key: &'static str) -> &'static str {
    for (entry_key, ru, en) in CATALOG {
        if *entry_key == key {
            return match lang {
                Lang::Ru => ru,
                Lang::En => en,
            };
        }
    }
    key
}

/// (ключ, русский, английский). Ключи уникальны, тексты непусты —
/// проверяется тестом в этом модуле.
static CATALOG: &[(&str, &str, &str)] = &[
    ("settings.language", "Язык интерфейса", "Interface language"),
    ("settings.title", "Настройки", "Settings"),
    ("sound.master_level", "Уровень мастера (живой)", "Master level (live)"),
    ("sound.peak_label", "Пик:", "Peak:"),
    (
        "sound.meter_hint",
        "Метр работает во время воспроизведения: сигнал после микса и лимитера.",
        "The meter runs during playback: signal after the mix and limiter.",
    ),
    ("sound.mixer", "Микшер дорожек", "Track mixer"),
    (
        "sound.mixer_hint",
        "Громкость дорожек и мастер действуют в предпросмотре и экспорте, сохраняются в проекте и участвуют в отмене.",
        "Track and master volumes apply to preview and export, are saved in the project and participate in undo.",
    ),
    ("sound.master", "Мастер", "Master"),
    ("sound.master_db", "Мастер, дБ", "Master, dB"),
    (
        "sound.reset_0db_hover",
        "Двойной клик — сбросить на 0 дБ",
        "Double-click to reset to 0 dB",
    ),
    ("sound.master_0db", "Мастер 0 дБ", "Master 0 dB"),
    ("sound.tracks", "Дорожки", "Tracks"),
    (
        "sound.lock_hover",
        "Заблокировать/разблокировать правки клипов дорожки",
        "Lock/unlock editing of this track's clips",
    ),
    ("sound.solo_hover", "Соло дорожки", "Solo this track"),
    (
        "sound.mute_hover",
        "Звук дорожки вкл/выкл (предпросмотр и экспорт)",
        "Mute/unmute track (preview and export)",
    ),
    ("sound.volume_db", "Громкость, дБ", "Volume, dB"),
    ("sound.pan", "Панорама", "Pan"),
    (
        "sound.pan_center_hover",
        "Двойной клик — вернуть в центр",
        "Double-click to recenter",
    ),
    ("sound.selected_clip", "Выбранный клип", "Selected clip"),
    (
        "sound.select_clip_hint",
        "Выберите клип на таймлайне — здесь появятся его громкость и итоговая слышимость.",
        "Select a clip on the timeline — its volume and total audibility will appear here.",
    ),
    ("sound.clip_volume_db", "Громкость клипа, дБ", "Clip volume, dB"),
    ("sound.total_label", "Итог:", "Total:"),
    ("sound.clip_label", "клип", "clip"),
    ("sound.track_label", "дорожка", "track"),
    ("sound.master_label", "мастер", "master"),
    ("export.title", "Экспорт MP4", "Export MP4"),
    (
        "export.intro",
        "Рендер выполняется системным FFmpeg в фоне; готовый файл появляется только после успешного завершения.",
        "Rendering runs with the system FFmpeg in the background; the finished file appears only after successful completion.",
    ),
    ("export.format", "Формат", "Format"),
    ("export.container", "Контейнер: MP4 (H.264, AAC)", "Container: MP4 (H.264, AAC)"),
    ("export.video_label", "Видео:", "Video:"),
    ("export.fps_label", "Частота экспорта:", "Export frame rate:"),
    ("export.as_project", "Как в проекте", "As in project"),
    (
        "export.audio_info",
        "Аудио: AAC · 48 кГц · 192 кбит/с",
        "Audio: AAC · 48 kHz · 192 kbps",
    ),
    (
        "export.layers_info",
        "Слои: V1 снизу, V2 и V3 поверх; звук — с учётом mute/solo, громкостей дорожек и мастера.",
        "Layers: V1 at the bottom, V2/V3 on top; audio respects mute/solo, track and master volumes.",
    ),
    ("export.params", "Параметры", "Parameters"),
    ("export.profile", "Профиль кодирования", "Encoding profile"),
    (
        "export.profile_fast",
        "Быстрый · 1080p без лишней нагрузки",
        "Fast · 1080p with low load",
    ),
    (
        "export.profile_balanced",
        "Сбалансированный · компактнее файл",
        "Balanced · smaller file",
    ),
    (
        "export.profile_quality",
        "Высокое качество · медленнее",
        "High quality · slower",
    ),
    (
        "export.profile_hint",
        "Быстрый профиль выбран по умолчанию, чтобы меньше загружать систему при экспорте 1080p.",
        "The Fast profile is the default to reduce system load when exporting 1080p.",
    ),
    ("export.platform_preset", "Платформенный пресет", "Platform preset"),
    ("export.none_manual", "Нет (вручную)", "None (manual)"),
    (
        "export.preset_hint",
        "Пресет задаёт разрешение и профиль кодирования. Контейнер всегда MP4 (H.264 + AAC 192 кбит/с).",
        "A preset sets resolution and encoding profile. The container is always MP4 (H.264 + AAC 192 kbps).",
    ),
    (
        "export.vaapi",
        "Аппаратное ускорение VA-API (декод и кодирование)",
        "VA-API hardware acceleration (decode and encode)",
    ),
    (
        "export.vaapi_ok",
        "Доступно: рендер-узел /dev/dri найден, а пробные декодирование и кодирование VA-API прошли успешно. Вместо CRF используется постоянный QP по профилю кодирования.",
        "Available: a /dev/dri render node was found and the VA-API decode/encode probes passed. Constant QP from the encoding profile is used instead of CRF.",
    ),
    (
        "export.vaapi_no",
        "Недоступно: нет рендер-узла /dev/dri, энкодера h264_vaapi или пробное декодирование/кодирование не прошло — всё останется программным.",
        "Unavailable: no /dev/dri render node or h264_vaapi encoder, or the decode/encode probe failed — everything stays software.",
    ),
    (
        "export.vaapi_checking",
        "Проверка доступности VA-API…",
        "Checking VA-API availability…",
    ),
    ("export.resolution", "Разрешение вывода", "Output resolution"),
    ("export.project_res", "Проектное", "Project"),
    (
        "export.resolution_hint",
        "Кадр масштабируется в выбранное разрешение; при несовпадении сторон добавляются чёрные поля.",
        "The frame is scaled to the chosen resolution; black bars are added if aspect ratios differ.",
    ),
    ("export.render", "Рендер", "Render"),
    (
        "export.measure",
        "Измерить громкость таймлайна",
        "Measure timeline loudness",
    ),
    (
        "export.measuring_status",
        "Замер громкости таймлайна…",
        "Measuring timeline loudness…",
    ),
    (
        "export.measuring",
        "Выполняется офлайн-замер громкости таймлайна…",
        "Offline timeline loudness measurement running…",
    ),
    (
        "export.integrated_label",
        "Интегрированная громкость:",
        "Integrated loudness:",
    ),
    ("export.true_peak_label", "истинный пик", "true peak"),
    (
        "export.loudness_hint",
        "Замер офлайн, по аудиомиксу таймлайна с учётом mute/solo, громкостей дорожек и мастера. Живой индикатор уровня во время воспроизведения — на странице «Звук».",
        "Offline measurement over the timeline audio mix, respecting mute/solo, track and master volumes. The live level meter during playback is on the Sound page.",
    ),
    (
        "export.choose_render",
        "Выбрать файл и начать рендер",
        "Choose file and start rendering",
    ),
    (
        "export.queue_add",
        "Добавить в очередь экспорта",
        "Add to export queue",
    ),
    (
        "export.choose_hint",
        "Выберите место сохранения в диалоге…",
        "Choose a save location in the dialog…",
    ),
    ("export.rendering_label", "Рендер:", "Rendering:"),
    (
        "export.render_started_hint",
        "Рендер начался, прогресс появится после первых обработанных кадров…",
        "Rendering started; progress appears after the first processed frames…",
    ),
    ("export.elapsed_label", "Прошло:", "Elapsed:"),
    ("export.cancel", "Отменить экспорт", "Cancel export"),
    (
        "export.cancel_status",
        "Останавливаем экспорт и удаляем только временный файл…",
        "Stopping export and deleting only the temporary file…",
    ),
    (
        "export.no_video_hint",
        "Добавьте доступный видеоклип на дорожку V1–V3.",
        "Add an available video clip to a V1–V3 track.",
    ),
    ("export.queue", "Очередь экспорта", "Export queue"),
    ("export.status_pending", "ожидает", "waiting"),
    ("export.status_rendering", "рендерится", "rendering"),
    ("export.status_done", "готов", "done"),
    ("export.status_canceled", "отменён", "canceled"),
    ("export.status_error", "ошибка:", "error:"),
    ("export.remove", "Убрать", "Remove"),
    (
        "export.removed_status",
        "Задание убрано из очереди:",
        "Removed job from queue:",
    ),
    (
        "export.clear_finished",
        "Очистить завершённые",
        "Clear finished",
    ),
    ("export.result", "Результат", "Result"),
    ("export.done_file_label", "Готовый файл:", "Finished file:"),
    ("export.size_label", "Размер:", "Size:"),
    ("export.size_mb", "МБ", "MB"),
    ("export.open_file", "Открыть файл", "Open file"),
    (
        "export.open_failed",
        "Не удалось открыть экспорт:",
        "Failed to open export:",
    ),
    ("export.show_folder", "Показать в папке", "Show in folder"),
    (
        "export.no_result_hint",
        "Готового экспорта в этой сессии пока нет. Существующий файл на диске рендер не перезаписывает до успешного завершения.",
        "No finished export in this session yet. Rendering never overwrites an existing file on disk until it completes successfully.",
    ),
];

impl crate::KadrixApp {
    /// Текущий язык интерфейса из настроек редактора.
    pub(crate) fn lang(&self) -> Lang {
        Lang::from_code(&self.editor_settings.language)
    }

    /// Перевод по ключу каталога на текущий язык.
    pub(crate) fn t(&self, key: &'static str) -> &'static str {
        tr(self.lang(), key)
    }
}

#[cfg(test)]
mod tests {
    use super::{Lang, CATALOG};
    use std::collections::HashSet;

    #[test]
    fn catalog_keys_unique_and_bilingual() {
        let mut seen = HashSet::new();
        for (key, ru, en) in CATALOG {
            assert!(seen.insert(*key), "дубль ключа {key}");
            assert!(!ru.trim().is_empty(), "пустой RU у {key}");
            assert!(!en.trim().is_empty(), "пустой EN у {key}");
        }
    }

    #[test]
    fn lookup_and_language_codes() {
        assert_eq!(super::tr(Lang::Ru, "sound.mixer"), "Микшер дорожек");
        assert_eq!(super::tr(Lang::En, "sound.mixer"), "Track mixer");
        assert_eq!(super::tr(Lang::En, "no.such.key"), "no.such.key");
        assert_eq!(Lang::from_code("en"), Lang::En);
        assert_eq!(Lang::from_code("xx"), Lang::Ru);
        assert_eq!(Lang::Ru.code(), "ru");
        assert_eq!(Lang::En.code(), "en");
        assert_eq!(Lang::default(), Lang::Ru);
    }
}
