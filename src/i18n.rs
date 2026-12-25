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

/// Множественное число: русская тройка форм по правилам языка,
/// английская пара (one/many по count == 1).
pub fn plural(
    lang: Lang,
    count: u64,
    ru: (&'static str, &'static str, &'static str),
    en_one: &'static str,
    en_many: &'static str,
) -> &'static str {
    match lang {
        Lang::Ru => crate::plural_ru(count, ru.0, ru.1, ru.2),
        Lang::En => {
            if count == 1 {
                en_one
            } else {
                en_many
            }
        }
    }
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
    ("media.title", "Материалы", "Media"),
    (
        "media.import_folder_hover",
        "Импортировать медиафайлы из папки (исходники на диске не изменяются)",
        "Import media files from a folder (source files on disk are not modified)",
    ),
    (
        "media.import_files_hover",
        "Выбрать видео-, аудио- и графические файлы…",
        "Choose video, audio and image files…",
    ),
    ("media.tab_library", "Библиотека", "Library"),
    ("media.tab_explorer", "Проводник", "Explorer"),
    ("media.tab_transitions", "Переходы", "Transitions"),
    ("media.search_hint", "Поиск материалов по имени…", "Search media by name…"),
    ("media.sort_label", "Сортировка:", "Sort:"),
    ("media.sort_asc_hover", "Сортировка по возрастанию", "Sort ascending"),
    ("media.sort_desc_hover", "Сортировка по убыванию", "Sort descending"),
    ("media.view_label", "Вид:", "View:"),
    ("media.cat_video", "Мои видео и изображения", "My videos and images"),
    ("media.cat_audio", "Музыка и звуковые эффекты", "Music and sound effects"),
    (
        "media.cat_graphics",
        "Графика, фоны и оверлеи",
        "Graphics, backgrounds and overlays",
    ),
    ("media.cat_titles", "Титры и шрифты", "Titles and fonts"),
    (
        "media.cat_transitions",
        "Переходы и эффекты",
        "Transitions and effects",
    ),
    ("media.cat_lut", "Цветовые пресеты и LUT", "Color presets and LUT"),
    ("media.cat_favorites", "Избранное", "Favorites"),
    ("media.sort_name", "Имя", "Name"),
    ("media.sort_date", "Дата изменения", "Modification date"),
    ("media.sort_duration", "Длительность", "Duration"),
    ("media.sort_size", "Размер", "Size"),
    ("media.view_grid", "Сетка", "Grid"),
    ("media.view_list", "Список", "List"),
    ("media.view_compact", "Компакт", "Compact"),
    ("media.all_materials", "Все материалы", "All media"),
    (
        "media.new_bin_from_filter",
        "Новый бин из текущего фильтра",
        "New bin from current filter",
    ),
    ("media.rename_bin_hover", "Переименовать бин", "Rename bin"),
    (
        "media.delete_bin_hover",
        "Удалить бин (файлы не удаляются)",
        "Delete bin (files are not deleted)",
    ),
    (
        "media.bins_hint",
        "Бины — сюда можно перетащить карточку материала",
        "Bins — drag a media card here",
    ),
    ("media.save", "Сохранить", "Save"),
    ("media.cancel", "Отмена", "Cancel"),
    ("media.bin_name_empty", "Имя бина не может быть пустым.", "Bin name cannot be empty."),
    ("media.delete_bin_label", "Удалить бин", "Delete bin"),
    ("media.quote_open", "«", "\""),
    (
        "media.delete_bin_suffix",
        "»? Файлы не пострадают.",
        "\"? Files will not be affected.",
    ),
    ("media.delete", "Удалить", "Delete"),
    ("media.home", "Домой", "Home"),
    ("media.videos_dir", "Видео", "Videos"),
    ("media.downloads", "Загрузки", "Downloads"),
    ("media.music", "Музыка", "Music"),
    ("media.images", "Изображения", "Images"),
    ("media.projects_folder", "Папка проектов", "Projects folder"),
    ("media.back", "Назад", "Back"),
    (
        "media.back_hover",
        "Перейти в родительскую папку",
        "Go to parent folder",
    ),
    ("media.refresh", "Обновить", "Refresh"),
    ("media.open_folder", "Открыть папку", "Open folder"),
    (
        "media.import_to_project",
        "Импортировать в проект",
        "Import to project",
    ),
    ("media.browser_missing_1", "Папка не существует:", "Folder does not exist:"),
    (
        "media.browser_missing_2",
        "\nВ тестовом/изолированном окружении HOME и XDG могут указывать на временный каталог — это ожидаемо, личные файлы не затрагиваются. Выберите папку кнопкой «Открыть папку».",
        "\nIn a test/isolated environment HOME and XDG may point to a temp directory — this is expected, personal files are not affected. Choose a folder with the \"Open folder\" button.",
    ),
    ("media.browser_not_folder", "Это не папка:", "This is not a folder:"),
    (
        "media.browser_unreadable",
        "Не удалось прочитать папку (нет доступа):",
        "Could not read the folder (no access):",
    ),
    (
        "media.browser_empty",
        "В этой папке нет медиафайлов (показаны только папки и медиа). Выберите другую папку или перетащите в окно файлы для импорта.",
        "This folder has no media files (only folders and media are shown). Choose another folder or drag files into the window to import.",
    ),
    (
        "media.hint_video",
        "Видео и изображения проекта. Двойной клик по карточке добавляет клип на таймлайн.",
        "Project videos and images. Double-click a card to add a clip to the timeline.",
    ),
    (
        "media.hint_audio",
        "Аудиофайлы проекта: выбранный файл можно прослушать в мониторе источника.",
        "Project audio files: preview the selected file in the source monitor.",
    ),
    (
        "media.hint_graphics",
        "Статичные изображения импортируются как обычный материал и показываются в категории «Мои видео и изображения».",
        "Still images are imported as regular media and shown under \"My videos and images\".",
    ),
    (
        "media.hint_titles",
        "Текстовые титры создаются в инспекторе выбранного клипа (текст и размер).",
        "Text titles are created in the selected clip's inspector (text and size).",
    ),
    (
        "media.hint_color",
        "Яркость, контраст, насыщенность и Lift/Gamma/Gain настраиваются на странице «Цвет».",
        "Brightness, contrast, saturation and Lift/Gamma/Gain are adjusted on the Color page.",
    ),
    (
        "media.hint_lut",
        "LUT .cube подключаются на странице «Цвет» у выбранного клипа.",
        "Connect .cube LUTs on the Color page for the selected clip.",
    ),
    ("media.in_project_label", "В проекте ·", "In project ·"),
    (
        "media.drop_import_hint",
        "Отпустите, чтобы импортировать файлы",
        "Release to import files",
    ),
    (
        "media.empty_favorites",
        "Избранных файлов пока нет — нажмите иконку звезды на карточке материала.",
        "No favorites yet — click the star icon on a media card.",
    ),
    (
        "media.empty_project",
        "Выберите файлы или папку для фонового импорта. Исходники останутся на диске.",
        "Choose files or a folder for background import. Sources stay on disk.",
    ),
    (
        "media.empty_category",
        "В этой категории нет подходящих материалов.",
        "No matching media in this category.",
    ),
    ("media.audio_label", "Аудио", "Audio"),
    ("media.video_label", "Видео", "Video"),
    ("media.in_bins_label", "В бинах:", "In bins:"),
    ("media.fav_add", "Добавить в избранное", "Add to favorites"),
    ("media.fav_remove", "Убрать из избранного", "Remove from favorites"),
    (
        "media.open_source",
        "Открыть в мониторе источника",
        "Open in source monitor",
    ),
    ("media.add_v1a1", "Добавить на V1 / A1", "Add to V1 / A1"),
    (
        "media.create_track_add",
        "Создать дорожку и добавить",
        "Create track and add",
    ),
    (
        "media.track_limit",
        "Достигнут предел в три дорожки этого типа.",
        "The limit of three tracks of this type has been reached.",
    ),
    ("media.create_proxy", "Создать прокси в кэш", "Create proxy in cache"),
    ("media.bins_menu", "Бины", "Bins"),
    ("media.no_bins", "Бинов пока нет", "No bins yet"),
    ("media.bin_remove_suffix", "убрать из бина", "remove from bin"),
    ("media.bin_add_suffix", "добавить в бин", "add to bin"),
    (
        "media.new_bin_with_media",
        "Новый бин с этим материалом",
        "New bin with this media",
    ),
    (
        "media.show_in_folder",
        "Показать файл в папке",
        "Show file in folder",
    ),
    (
        "media.remove_from_project",
        "Удалить из проекта",
        "Remove from project",
    ),
    ("media.clip_effects", "Эффекты клипа", "Clip effects"),
    ("media.fx_none", "Без эффекта", "No effect"),
    ("media.fx_mono", "Чёрно-белый", "Black & white"),
    ("media.fx_warm", "Тёплая плёнка", "Warm film"),
    ("media.fx_cool", "Холодный тон", "Cool tone"),
    ("media.fx_vintage", "Винтаж", "Vintage"),
    ("media.fx_vignette", "Виньетка", "Vignette"),
    ("media.fx_sharpen", "Резкость", "Sharpen"),
    ("media.fx_soft", "Мягкий фокус", "Soft focus"),
    ("media.effect_strength", "Сила эффекта", "Effect strength"),
    (
        "media.select_video_clip_hint",
        "Выберите видеоклип на таймлайне, чтобы применить эффект.",
        "Select a video clip on the timeline to apply an effect.",
    ),
    (
        "media.effects_note",
        "Список содержит только реализованные эффекты; выбор сохраняется в проекте и учитывается при рендере.",
        "Only implemented effects are listed; the choice is saved in the project and used at render.",
    ),
    (
        "media.setup_transition_v1",
        "Настроить переход на стыке V1…",
        "Set up transition at V1 junction…",
    ),
    (
        "media.transition_hint",
        "Переход настраивается на стыке клипов: выберите стык на таймлайне или откройте вкладку «Переходы».",
        "Transitions are set at clip junctions: select a junction on the timeline or open the Transitions tab.",
    ),
    (
        "media.transitions_tab_hint",
        "Перетащите переход на стык клипов на таймлайне или нажмите на плитку, чтобы применить к выбранному стыку.",
        "Drag a transition onto a clip junction on the timeline, or click a tile to apply it to the selected junction.",
    ),
    ("media.tr_crossfade", "Смешивание", "Crossfade"),
    ("media.tr_dip_black", "Через чёрный", "Dip to black"),
    ("media.tr_dip_white", "Через белый", "Dip to white"),
    ("media.tr_wipe_left", "Вытеснение влево", "Wipe left"),
    ("media.tr_wipe_right", "Вытеснение вправо", "Wipe right"),
    ("media.tr_slide_left", "Сдвиг влево", "Slide left"),
    ("media.tr_slide_right", "Сдвиг вправо", "Slide right"),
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
