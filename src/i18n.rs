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
    ("tl.title", "Таймлайн", "Timeline"),
    ("tl.add_video_track", "Добавить видеодорожку", "Add video track"),
    ("tl.video_tracks_full", "Уже добавлены V1–V3", "V1–V3 already added"),
    ("tl.add_audio_track", "Добавить аудиодорожку", "Add audio track"),
    ("tl.audio_tracks_full", "Уже добавлены A1–A3", "A1–A3 already added"),
    ("tl.zoom_out_hover", "Уменьшить масштаб таймлайна", "Decrease timeline zoom"),
    ("tl.zoom_hover", "Масштаб таймлайна", "Timeline zoom"),
    ("tl.zoom_in_hover", "Увеличить масштаб таймлайна", "Increase timeline zoom"),
    ("tl.seconds_short", "с", "s"),
    (
        "tl.scroll_left_hover",
        "Прокрутить таймлайн влево на 10 секунд",
        "Scroll the timeline left by 10 seconds",
    ),
    (
        "tl.scroll_right_hover",
        "Прокрутить таймлайн вправо на 10 секунд",
        "Scroll the timeline right by 10 seconds",
    ),
    ("tl.heights_label", "Дорожки:", "Tracks:"),
    ("tl.height_standard", "Стандарт · видео 72, аудио 56", "Standard · video 72, audio 56"),
    ("tl.height_compact", "Компактно · видео 52, аудио 40", "Compact · video 52, audio 40"),
    ("tl.height_large", "Крупно · видео 92, аудио 68", "Large · video 92, audio 68"),
    ("tl.height_custom", "Свои размеры", "Custom sizes"),
    (
        "tl.height_standard_px",
        "Стандарт · видео 72 px, аудио 56 px",
        "Standard · video 72 px, audio 56 px",
    ),
    (
        "tl.height_compact_px",
        "Компактно · видео 52 px, аудио 40 px",
        "Compact · video 52 px, audio 40 px",
    ),
    (
        "tl.height_large_px",
        "Крупно · видео 92 px, аудио 68 px",
        "Large · video 92 px, audio 68 px",
    ),
    (
        "tl.heights_hover",
        "Высота дорожек: отдельно для видео и аудио",
        "Track height: separately for video and audio",
    ),
    ("tl.edit_label", "Правка:", "Edit:"),
    ("tl.place_label", "Размещение:", "Placement:"),
    (
        "tl.place_hover",
        "Overwrite заменяет диапазон на затронутых дорожках без сдвига; Insert раздвигает затронутые дорожки в точке курсора (F9 — Insert, F10 — Overwrite)",
        "Overwrite replaces the range on affected tracks without shifting; Insert pushes affected tracks apart at the cursor (F9 — Insert, F10 — Overwrite)",
    ),
    (
        "tl.mode_overwrite_hover",
        "Новые клипы заменяют диапазон на затронутых дорожках; остальные клипы не сдвигаются",
        "New clips replace the range on affected tracks; other clips do not shift",
    ),
    (
        "tl.mode_insert_hover",
        "Новые клипы раздвигают затронутые дорожки в точке размещения",
        "New clips push affected tracks apart at the drop point",
    ),
    ("tl.tool_label", "Инструмент:", "Tool:"),
    ("tl.tool_selection", "Выбор", "Selection"),
    ("tl.tool_roll", "Roll", "Roll"),
    ("tl.tool_slip", "Slip", "Slip"),
    ("tl.tool_slide", "Slide", "Slide"),
    ("tl.tool_hand", "Рука", "Hand"),
    ("tl.tool_zoom", "Масштаб", "Zoom"),
    (
        "tl.tool_selection_hover",
        "Выбор: перемещение тела клипа и триммы краями (V)",
        "Selection: move clip body and trim edges (V)",
    ),
    (
        "tl.tool_roll_hover",
        "Roll: перетаскивание у стыка двигает стык, суммарная длина сохраняется (R; Alt + кнопки влево/вправо — на кадр)",
        "Roll: dragging at a junction moves the junction, total length is preserved (R; Alt + Left/Right — by one frame)",
    ),
    (
        "tl.tool_slip_hover",
        "Slip: перетаскивание тела меняет исходное окно без сдвига клипа (Y; Ctrl + кнопки влево/вправо — на кадр)",
        "Slip: dragging the body changes the source window without moving the clip (Y; Ctrl + Left/Right — by one frame)",
    ),
    (
        "tl.tool_slide_hover",
        "Slide: перетаскивание тела двигает клип и соседей без зазоров (T; Shift + кнопки влево/вправо — на кадр)",
        "Slide: dragging the body moves the clip and neighbors without gaps (T; Shift + Left/Right — by one frame)",
    ),
    (
        "tl.tool_hand_hover",
        "Рука: перетаскивание сдвигает вид таймлайна, клипы не правятся (H)",
        "Hand: dragging pans the timeline view, clips are not edited (H)",
    ),
    (
        "tl.tool_zoom_hover",
        "Масштаб: протяжка выделяет диапазон и увеличивает его; Esc отменяет (Z)",
        "Zoom: drag to select a range and zoom into it; Esc cancels (Z)",
    ),
    ("tl.one_frame_back", "−1 кадр", "−1 frame"),
    ("tl.one_frame_fwd", "+1 кадр", "+1 frame"),
    ("tl.apply_tool", "Применить", "Apply"),
    (
        "tl.trim_back_suffix",
        "на один кадр назад к выбранному клипу",
        "back by one frame to the selected clip",
    ),
    (
        "tl.trim_fwd_suffix",
        "на один кадр вперёд к выбранному клипу",
        "forward by one frame to the selected clip",
    ),
    ("tl.split_button", "Разрезать", "Split"),
    (
        "tl.split_hover",
        "Разрезать выбранный клип в позиции курсора · S",
        "Split the selected clip at the cursor · S",
    ),
    ("tl.ripple_button", "Со сдвигом", "Ripple delete"),
    (
        "tl.ripple_hover",
        "Удалить выбранный клип и сдвинуть последующие · Shift+Delete",
        "Delete the selected clip and shift following clips · Shift+Delete",
    ),
    ("tl.delete", "Удалить", "Delete"),
    ("tl.delete_hover", "Удалить выбранный клип", "Delete the selected clip"),
    ("tl.add_marker", "+ Маркер", "+ Marker"),
    (
        "tl.add_marker_hover",
        "Добавить маркер в позиции курсора · M",
        "Add a marker at the cursor · M",
    ),
    ("tl.snap_button", "Привязка", "Snapping"),
    ("tl.snap_hover", "Привязка к сетке · N", "Snap to grid · N"),
    ("tl.time_label", "ВРЕМЯ", "TIME"),
    ("tl.kind_video", "видео", "video"),
    ("tl.kind_audio", "аудио", "audio"),
    (
        "tl.lock_hover_suffix",
        "заблокировать/разблокировать правки дорожки",
        "lock/unlock track editing",
    ),
    (
        "tl.mute_hover_suffix",
        "звук дорожки вкл/выкл (предпросмотр и экспорт)",
        "track audio on/off (preview and export)",
    ),
    ("tl.solo_hover_suffix", "соло дорожки", "track solo"),
    (
        "tl.hidden_hover_suffix",
        "видимость видео (звук дорожки сохраняется)",
        "video visibility (track audio is preserved)",
    ),
    ("tl.toggle_lock", "Замок", "Lock"),
    ("tl.toggle_mute", "Mute", "Mute"),
    ("tl.toggle_solo", "Соло", "Solo"),
    ("tl.toggle_hidden", "Скрытие видео", "Video visibility"),
    ("tl.track_status_label", "Дорожка", "Track"),
    ("tl.enabled", "включено", "on"),
    ("tl.disabled", "выключено", "off"),
    (
        "tl.drop_clip_hint",
        "Отпустите на дорожку — клип появится в этой позиции",
        "Drop onto a track — the clip lands at this position",
    ),
    (
        "tl.drop_files_hint",
        "Отпустите файлы для импорта в медиатеку",
        "Drop files to import them into the media pool",
    ),
    (
        "tl.bin_already_label",
        "Материал уже находится в бине",
        "Media is already in bin",
    ),
    ("tl.bin_added_label", "Добавлено в бин", "Added to bin"),
    ("tl.quote_close", "»", "\""),
    ("tl.source_missing", "Источник отсутствует", "Source missing"),
    ("tl.split_here", "Разрезать здесь", "Split here"),
    (
        "tl.ripple_delete",
        "Удалить со сдвигом (Ripple)",
        "Delete with shift (Ripple)",
    ),
    ("tl.remove_transition", "Убрать переход", "Remove transition"),
    ("tl.duplicate", "Дублировать", "Duplicate"),
    ("tl.unmute", "Включить звук", "Unmute"),
    ("tl.mute", "Отключить звук", "Mute"),
    ("tl.change_speed", "Изменить скорость", "Change speed"),
    ("tl.disconnect_audio", "Отсоединить аудио", "Detach audio"),
    ("tl.unlink", "Разорвать связь", "Unlink"),
    (
        "tl.remove_audio",
        "Убрать аудио с таймлайна",
        "Remove audio from timeline",
    ),
    ("tl.transition_tip_label", "Переход", "Transition"),
    (
        "tl.transition_tip_suffix",
        "Нажмите, чтобы настроить",
        "Click to set up",
    ),
    (
        "tl.junction_hint",
        "Стык клипов. Перетащите сюда переход или нажмите, чтобы добавить",
        "Clip junction. Drag a transition here or click to add one",
    ),
    ("tl.transition_applied", "Переход применён", "Transition applied"),
    ("tl.transition_added", "Переход добавлен", "Transition added"),
    ("tl.transition_removed", "Переход удалён.", "Transition removed."),
    (
        "tl.track_locked_status",
        "Дорожка заблокирована: громкость клипа не изменена.",
        "Track is locked: clip volume unchanged.",
    ),
    ("tl.clip_speed_label", "Скорость клипа:", "Clip speed:"),
    (
        "tl.roll_drag_error",
        "Roll: перетаскивайте клип у стыка со смежным клипом.",
        "Roll: drag a clip at a junction with a neighbor.",
    ),
    (
        "tl.v1_overlap_error",
        "Эта позиция недоступна: клипы V1 не могут перекрываться. Переместите указатель в свободное место или на V2/V3.",
        "This position is unavailable: V1 clips cannot overlap. Move the pointer to a free spot or to V2/V3.",
    ),
    (
        "tl.linked_v1_error",
        "Связанный видеоклип не помещается на V1 в этой позиции — пара не изменена.",
        "The linked video clip does not fit on V1 at this position — the pair is unchanged.",
    ),
    (
        "tl.linked_sync_error",
        "Операция изменит связанную пару по-разному и нарушит синхронизацию — пара не изменена. Разорвите связь, если нужно редактировать клипы по отдельности.",
        "This operation would change the linked pair differently and break sync — the pair is unchanged. Unlink if you need to edit the clips separately.",
    ),
    ("tl.seconds_suffix", "сек", "sec"),
    ("tl.preparing_media", "Подготовка медиа…", "Preparing media…"),
    ("insp.ws_inspector", "Инспектор", "Inspector"),
    ("insp.ws_color", "Цвет · Грейд", "Color · Grade"),
    ("insp.ws_sound", "Звук · Микшер", "Sound · Mixer"),
    ("insp.ws_export", "Экспорт", "Export"),
    ("insp.select_clip", "Выберите клип на таймлайне.", "Select a clip on the timeline."),
    (
        "insp.track_locked_suffix",
        "заблокирована — правки клипа отключены.",
        "is locked — clip editing is disabled.",
    ),
    (
        "insp.source_duration_label",
        "Длительность источника:",
        "Source duration:",
    ),
    ("insp.proxy_title", "Прокси (предпросмотр)", "Proxy (preview)"),
    ("insp.proxy_ready_label", "Готовый прокси в кэше:", "Proxy ready in cache:"),
    (
        "insp.proxy_none",
        "Прокси нет — предпросмотр использует оригинал",
        "No proxy — preview uses the original",
    ),
    (
        "insp.use_proxies",
        "Использовать прокси, если есть",
        "Use proxy if available",
    ),
    ("insp.proxy_generating_label", "Генерация прокси:", "Generating proxy:"),
    ("insp.proxy_cancel", "Отменить генерацию прокси", "Cancel proxy generation"),
    (
        "insp.proxy_cancel_status",
        "Останавливаем генерацию прокси; временный файл будет удалён.",
        "Stopping proxy generation; the temporary file will be deleted.",
    ),
    ("insp.proxy_recreate", "Пересоздать прокси", "Recreate proxy"),
    (
        "insp.proxy_create",
        "Создать прокси (854px, в кэш)",
        "Create proxy (854px, into cache)",
    ),
    ("insp.transform", "Преобразование", "Transform"),
    ("insp.source_start", "Начало источника", "Source start"),
    ("insp.position_label", "Позиция:", "Position:"),
    ("insp.length_label", "Длина:", "Length:"),
    ("insp.speed", "Скорость", "Speed"),
    ("insp.text_title", "Текстовый титр", "Text title"),
    ("insp.title_size", "Размер титра", "Title size"),
    (
        "insp.title_hint",
        "Введите текст выше — появятся настройки стиля, объёма 2.5D и «Авто бит».",
        "Enter text above — style, 2.5D extrusion and Auto-beat controls will appear.",
    ),
    (
        "insp.linked_note",
        "Связанная пара видео/аудио: перемещение, триммы, разрезание, удаление и скорость применяются к обоим клипам.",
        "Linked video/audio pair: move, trims, split, delete and speed apply to both clips.",
    ),
    (
        "insp.remove_audio_note",
        "Убрать аудио (видео останется без звука)",
        "Remove audio (video stays silent)",
    ),
    ("insp.scale", "Масштаб", "Scale"),
    ("insp.keys_now_label", "Сейчас по ключам:", "Currently from keys:"),
    ("insp.key_scale", "Ключевой кадр масштаба", "Scale keyframe"),
    ("insp.offset_x", "Смещение X (px)", "Offset X (px)"),
    ("insp.offset_y", "Смещение Y (px)", "Offset Y (px)"),
    ("insp.key_position", "Ключевой кадр позиции", "Position keyframe"),
    ("insp.now_position_label", "сейчас:", "now:"),
    ("insp.key_opacity_suffix", "непрозр.", "opacity"),
    ("insp.key_scale_suffix", "масштаб", "scale"),
    ("insp.key_rotation_suffix", "поворот", "rotation"),
    ("insp.key_label", "ключ", "key"),
    (
        "insp.keys_hint",
        "Позиция, прозрачность, масштаб и поворот анимируются линейно между ключами в превью и экспорте (подсегментами по границам ключей); при живом воспроизведении берётся значение на момент старта декодера.",
        "Position, opacity, scale and rotation are interpolated linearly between keys in preview and export (in sub-segments at key boundaries); during live playback the value at decoder start is used.",
    ),
    ("insp.rotation", "Поворот", "Rotation"),
    ("insp.key_rotation", "Ключевой кадр поворота", "Rotation keyframe"),
    ("insp.source_not_found", "исходник не найден", "source not found"),
    (
        "insp.layers_note",
        "Слои V1–V3 компонуются в предпросмотре и экспорте.",
        "V1–V3 layers are composited in preview and export.",
    ),
    ("insp.layer_opacity", "Прозрачность слоя", "Layer opacity"),
    ("insp.opacity", "Непрозрачность", "Opacity"),
    ("insp.key_opacity", "Ключевой кадр прозрачности", "Opacity keyframe"),
    ("insp.now_label", "Сейчас:", "Now:"),
    ("insp.opacity_100", "Непрозрачность 100%", "Opacity 100%"),
    (
        "insp.opacity_video_only",
        "Непрозрачность действует только для видеоклипов.",
        "Opacity applies to video clips only.",
    ),
    ("insp.txt_color", "Цвет текста", "Text color"),
    ("insp.txt_vertical", "По вертикали", "Vertical position"),
    ("insp.txt_align", "Выравнивание", "Alignment"),
    ("insp.txt_align_left", "Слева", "Left"),
    ("insp.txt_align_center", "По центру", "Center"),
    ("insp.txt_align_right", "Справа", "Right"),
    ("insp.txt_font", "Шрифт", "Font"),
    ("insp.txt_font_default", "По умолчанию", "Default"),
    (
        "insp.txt_font_missing",
        "Файл шрифта не найден — используется стандартный.",
        "Font file not found — using the standard font.",
    ),
    ("insp.txt_outline", "Обводка", "Outline"),
    ("insp.txt_shadow", "Тень", "Shadow"),
    ("insp.txt_shadow_offset", "Смещение тени", "Shadow offset"),
    ("insp.txt_shadow_alpha", "Прозрачность тени", "Shadow opacity"),
    ("insp.txt_box", "Подложка", "Background box"),
    ("insp.txt_box_alpha", "Плотность подложки", "Box density"),
    ("insp.txt_box_border", "Поля подложки", "Box padding"),
    ("insp.txt_in_label", "Появление", "Entrance"),
    ("insp.txt_out_label", "Уход", "Exit"),
    ("insp.txt_anim_none", "Нет", "None"),
    ("insp.txt_anim_fade", "Затухание", "Fade"),
    ("insp.txt_anim_pop", "Поп («прыжок»)", "Pop (\"bounce\")"),
    ("insp.txt_anim_rise", "Подъём снизу", "Rise from below"),
    (
        "insp.txt_anim_duration",
        "Длительность анимации, с",
        "Animation duration, s",
    ),
    (
        "insp.txt_depth_layers",
        "Объём 2.5D: слои экструзии",
        "2.5D depth: extrusion layers",
    ),
    ("insp.txt_depth_step", "Шаг экструзии, px", "Extrusion step, px"),
    ("insp.txt_depth_angle", "Направление объёма, °", "Depth direction, °"),
    (
        "insp.txt_beat_sync",
        "Пульс по биту («Авто бит»)",
        "Beat pulse (\"Auto beat\")",
    ),
    ("insp.txt_beat_strength", "Сила пульса", "Pulse strength"),
    ("insp.txt_beats_found_label", "Битов найдено:", "Beats found:"),
    (
        "insp.txt_beats_not_analyzed",
        "Биты ещё не проанализированы для этого диапазона.",
        "Beats not analyzed for this range yet.",
    ),
    ("insp.txt_find_beats", "Найти биты клипа", "Find clip beats"),
    (
        "insp.txt_beat_none_status",
        "Авто бит: биты не найдены (нет звука или ровный тон).",
        "Auto beat: no beats found (no audio or a steady tone).",
    ),
    (
        "insp.txt_beat_found_status_label",
        "Авто бит: найдено битов",
        "Auto beat: beats found",
    ),
    ("insp.fx_locked_label", "Эффект:", "Effect:"),
    ("insp.track_locked_short", "дорожка заблокирована", "track locked"),
    (
        "insp.fx_note",
        "Эффект применяется в предпросмотре и экспорте.",
        "The effect applies in preview and export.",
    ),
    ("insp.tr_title", "Переход на стыке", "Junction transition"),
    ("insp.tr_duration", "Длительность, сек", "Duration, sec"),
    (
        "insp.tr_effective_label",
        "Фактическая длительность:",
        "Effective duration:",
    ),
    (
        "insp.tr_no_handles",
        "Запасных кадров на стыке нет: переход не действует",
        "No spare frames at the junction: transition has no effect",
    ),
    (
        "insp.tr_apply_all",
        "Применить ко всем стыкам",
        "Apply to all junctions",
    ),
    (
        "insp.tr_apply_all_confirm",
        "Применить этот переход ко всем стыкам?",
        "Apply this transition to all junctions?",
    ),
    ("insp.yes", "Да", "Yes"),
    ("insp.no", "Нет", "No"),
    (
        "insp.tr_applied_all_label",
        "Переход применён к стыкам:",
        "Transition applied to junctions:",
    ),
    (
        "insp.tr_no_junctions",
        "Стыков для перехода не найдено.",
        "No junctions found for the transition.",
    ),
    (
        "insp.tr_locked_note",
        "Дорожка заблокирована: переход изменить нельзя",
        "Track is locked: the transition cannot be changed",
    ),
    (
        "col.intro",
        "Коррекция выбранного клипа. Предпросмотр и экспорт выполняет системный FFmpeg; параметры сохраняются в проекте.",
        "Correction for the selected clip. Preview and export are handled by the system FFmpeg; parameters are saved in the project.",
    ),
    ("col.curves", "Кривые", "Curves"),
    (
        "col.curves_hint",
        "Перетаскивание двигает точку, двойной клик добавляет, правый клик по полю убирает ближайшую. Кривые применяются после яркости/контраста и баланса в превью и экспорте.",
        "Drag to move a point, double-click to add, right-click the plot to remove the nearest. Curves apply after brightness/contrast and balance in preview and export.",
    ),
    ("col.curve_master", "Мастер", "Master"),
    ("col.curve_red", "Красный", "Red"),
    ("col.curve_green", "Зелёный", "Green"),
    ("col.curve_blue", "Синий", "Blue"),
    ("col.reset", "Сбросить", "Reset"),
    ("col.lut_title", "LUT (.cube)", "LUT (.cube)"),
    (
        "col.lut_hint",
        "LUT применяется после кривых в превью и экспорте. Файл должен оставаться на месте — в проекте хранится только путь к нему.",
        "The LUT applies after curves in preview and export. The file must stay in place — the project stores only its path.",
    ),
    ("col.lut_file_label", "Файл:", "File:"),
    ("col.lut_name_label", "Название:", "Title:"),
    ("col.lut_size_label", "Размер таблицы:", "Table size:"),
    ("col.interp_label", "Интерполяция:", "Interpolation:"),
    ("col.interp_nearest", "Ближайшая", "Nearest"),
    ("col.interp_trilinear", "Трилинейная", "Trilinear"),
    ("col.interp_tetra", "Тетраэдральная", "Tetrahedral"),
    ("col.lut_strength", "Сила LUT", "LUT strength"),
    (
        "col.lut_missing",
        "Файл не найден — LUT пропущен при рендере.",
        "File not found — LUT is skipped at render.",
    ),
    ("col.lut_reset", "Сбросить LUT", "Reset LUT"),
    ("col.lut_none", "LUT не выбран.", "No LUT selected."),
    ("col.lut_choose", "Выбрать .cube…", "Choose .cube…"),
    (
        "col.lut_read_error_label",
        "не удалось прочитать файл:",
        "failed to read file:",
    ),
    ("col.correction", "Коррекция", "Correction"),
    ("col.brightness", "Яркость", "Brightness"),
    ("col.contrast", "Контраст", "Contrast"),
    ("col.saturation", "Насыщенность", "Saturation"),
    (
        "col.toning",
        "Тонирование · тени, средние тона и света",
        "Toning · shadows, midtones and highlights",
    ),
    (
        "col.wheel_hint",
        "Колесо задаёт оттенок области; маркер в центре — нейтральный тон.",
        "The wheel sets the area tint; the center marker is neutral.",
    ),
    ("col.effect", "Эффект", "Effect"),
    ("col.scope_histogram", "Гистограмма программы", "Program histogram"),
    (
        "col.scope_no_frame",
        "Нет кадра программы — подвигайте курсор по таймлайну.",
        "No program frame — move the cursor over the timeline.",
    ),
    ("col.scope_waveform", "Волна (waveform)", "Waveform"),
    ("col.scope_vectorscope", "Вектороскоп (vectorscope)", "Vectorscope"),
    (
        "col.scope_parade_hint",
        "Слева — яркость, справа — каналы RGB. Прозрачные области не учитываются.",
        "Left — luma, right — RGB channels. Transparent areas are ignored.",
    ),
    ("col.scope_luma", "Яркость", "Luma"),
    ("col.scope_parade", "RGB-парад", "RGB parade"),
    (
        "col.scope_waveform_hint",
        "Горизонталь — позиция в кадре, вертикаль — яркость (0–100 IRE). Режим «RGB-парад» показывает волну каждого канала отдельно.",
        "Horizontal — position in frame, vertical — luma (0–100 IRE). RGB parade mode shows each channel's waveform separately.",
    ),
    (
        "col.scope_vectorscope_hint",
        "Вектороскоп: цветность кадра — Cb по горизонтали, Cr по вертикали; центр — серый, окружности 50% и 100%, тёплая линия — телесный тон.",
        "Vectorscope: frame chroma — Cb horizontally, Cr vertically; center is gray, circles are 50% and 100%, the warm line is skin tone.",
    ),
    ("vw.monitor_timeline_hover", "Показать смонтированный таймлайн", "Show the edited timeline"),
    ("vw.tab_timeline", "Монтаж", "Timeline"),
    ("vw.tab_source", "Источник", "Source"),
    (
        "vw.monitor_source_hover",
        "Показать выбранный исходник с его In/Out",
        "Show the selected source with its In/Out",
    ),
    ("vw.quality_label", "Качество:", "Quality:"),
    ("vw.quality_full", "Полное", "Full"),
    ("vw.quality_auto", "Авто", "Auto"),
    ("vw.source_stop_hover", "Остановить предпросмотр источника", "Stop source preview"),
    ("vw.source_play_hover", "Воспроизвести источник", "Play source"),
    (
        "vw.source_loop_hover",
        "Зацикленное воспроизведение источника (In–Out)",
        "Loop source playback (In–Out)",
    ),
    ("vw.source_bad_time", "Неверный формат времени источника.", "Invalid source time format."),
    (
        "vw.set_in_hover",
        "Установить начало выделения на текущем кадре",
        "Set selection start at the current frame",
    ),
    (
        "vw.set_out_hover",
        "Установить конец выделения на текущем кадре",
        "Set selection end at the current frame",
    ),
    ("vw.reset_inout", "Сброс In/Out", "Reset In/Out"),
    ("vw.reset_inout_hover", "Выбрать весь источник", "Select the whole source"),
    ("vw.insert_range", "+ Вставить", "+ Insert"),
    (
        "vw.insert_range_hover",
        "Вставить выбранный диапазон на таймлайн",
        "Insert the selected range into the timeline",
    ),
    (
        "vw.select_file_hint",
        "Выберите файл в медиатеке для просмотра.",
        "Select a file in the media pool to preview it.",
    ),
    ("vw.cursor_label", "Курсор монтажа:", "Timeline cursor:"),
    ("vw.hint_loading_timeline", "Загрузка кадра монтажа…", "Loading timeline frame…"),
    (
        "vw.hint_source_missing",
        "Исходник клипа не найден в проекте — перепривяжите медиа",
        "Clip source not found in the project — relink the media",
    ),
    (
        "vw.hint_file_unavailable",
        "Файл исходника недоступен — перепривяжите медиа или проверьте диск",
        "Source file unavailable — relink the media or check the disk",
    ),
    (
        "vw.hint_no_video_track",
        "В активном клипе нет видеодорожки",
        "The active clip has no video track",
    ),
    (
        "vw.hint_waiting_frame",
        "Видеоклип выбран; ожидание кадра или ошибка декодирования",
        "Video clip selected; waiting for a frame or a decode error",
    ),
    (
        "vw.hint_hidden_track",
        "Видеоклип под курсором есть, но его дорожка скрыта или не в соло — включите глаз в заголовке дорожки",
        "There is a video clip under the cursor, but its track is hidden or not soloed — enable the eye in the track header",
    ),
    (
        "vw.hint_audio_only",
        "На этой позиции есть аудио, но нет видеоклипа",
        "There is audio at this position, but no video clip",
    ),
    (
        "vw.hint_gap",
        "Пустой участок (gap): на этой позиции нет видеоклипа",
        "Empty gap: there is no video clip at this position",
    ),
    ("vw.hint_add_video", "Добавьте видеоклип на таймлайн", "Add a video clip to the timeline"),
    (
        "vw.hint_source_unavailable",
        "Файл источника недоступен — перепривяжите медиа",
        "Source file unavailable — relink the media",
    ),
    (
        "vw.hint_source_audio",
        "Выбран аудиофайл — у него нет видеокадра",
        "An audio file is selected — it has no video frame",
    ),
    ("vw.hint_source_loading", "Загрузка кадра источника…", "Loading source frame…"),
    (
        "vw.hint_select_video",
        "Выберите видео в медиатеке слева",
        "Select a video in the media pool on the left",
    ),
    (
        "vw.black_frame_overlay",
        "Чёрный кадр при активных видеоклипах под курсором: проверьте позицию курсора и доступность исходников (ошибки FFmpeg — в статус-строке)",
        "Black frame with active video clips under the cursor: check the cursor position and source availability (FFmpeg errors are in the status line)",
    ),
    ("vw.source_title_label", "Источник", "Source"),
    ("vw.program_title_label", "Монтаж", "Timeline"),
    ("vw.go_start_hover", "Перейти в начало", "Go to start"),
    ("vw.frame_back_hover", "На один кадр назад", "One frame back"),
    ("vw.pause_timeline_hover", "Пауза монтажа", "Pause timeline"),
    ("vw.play_timeline_hover", "Воспроизвести монтаж", "Play timeline"),
    ("vw.frame_fwd_hover", "На один кадр вперёд", "One frame forward"),
    ("vw.go_end_hover", "Перейти в конец таймлайна", "Go to timeline end"),
    ("vw.loop_timeline_hover", "Зацикленное воспроизведение монтажа", "Loop timeline playback"),
    (
        "vw.bad_timecode_status",
        "Время: HH:MM:SS:FF, кадры числом или +N/-N кадров.",
        "Time: HH:MM:SS:FF, frame number, or +N/-N frames.",
    ),
    ("vw.duration_hover", "Длительность монтажа", "Timeline duration"),
    ("vw.safe_zones", "Зоны", "Zones"),
    (
        "vw.safe_zones_hover",
        "Безопасные зоны кадра: действие 95% / текст 90% и центр",
        "Safe zones: action 95% / text 90% and center",
    ),
    ("vw.zoom_reset_hover", "Сбросить масштаб вьювера", "Reset viewer zoom"),
    (
        "top.app_tagline",
        "NexoraStudio · монтажный редактор",
        "NexoraStudio · video editor",
    ),
    ("top.commands", "Команды (Ctrl+K)", "Commands (Ctrl+K)"),
    ("top.menu_file", "Файл", "File"),
    ("top.projects", "Проекты…", "Projects…"),
    ("top.saving", "Сохранение…", "Saving…"),
    ("top.modified", "Изменено", "Modified"),
    ("top.saved", "Сохранено", "Saved"),
    ("top.import_media", "Импортировать медиа…", "Import media…"),
    ("top.open_project", "Открыть проект…", "Open project…"),
    ("top.save_project", "Сохранить проект · Ctrl+S", "Save project · Ctrl+S"),
    ("top.export_mp4", "Экспорт MP4…", "Export MP4…"),
    ("top.export_hover_ok", "Экспортировать проект в MP4", "Export the project to MP4"),
    ("top.menu_edit", "Правка", "Edit"),
    ("top.undo", "Отменить · Ctrl+Z", "Undo · Ctrl+Z"),
    ("top.redo", "Повторить · Ctrl+Shift+Z", "Redo · Ctrl+Shift+Z"),
    ("top.menu_montage", "Монтаж", "Timeline"),
    ("top.timeline_tools", "Инструменты таймлайна", "Timeline tools"),
    ("top.split_clip", "Разрезать выбранный клип · S", "Split selected clip · S"),
    ("top.delete_clip", "Удалить клип · Delete", "Delete clip · Delete"),
    (
        "top.ripple_delete_clip",
        "Удалить со сдвигом · Shift+Delete",
        "Ripple delete · Shift+Delete",
    ),
    ("top.snap_on", "Привязка включена · N", "Snapping on · N"),
    ("top.snap_off", "Привязка выключена · N", "Snapping off · N"),
    ("top.fit_timeline", "Вписать таймлайн · Shift+Z", "Fit timeline · Shift+Z"),
    ("top.playback_menu", "Воспроизведение", "Playback"),
    ("top.pause", "Пауза · Space", "Pause · Space"),
    ("top.play", "Воспроизвести · Space", "Play · Space"),
    ("top.frame_back", "На кадр назад", "Frame back"),
    ("top.frame_fwd", "На кадр вперёд", "Frame forward"),
    ("top.menu_view", "Вид", "View"),
    ("top.media_pool", "Медиатека", "Media pool"),
    (
        "top.media_pool_montage_hover",
        "На странице «Монтаж» медиатека всегда видна",
        "On the Timeline page the media pool is always visible",
    ),
    (
        "top.single_monitor",
        "Один монитор: Источник / Монтаж",
        "Single monitor: Source / Timeline",
    ),
    ("top.reset_panels", "Сбросить расположение панелей", "Reset panel layout"),
    (
        "top.reset_panels_hover",
        "Вернуть медиатеку, монитор, таймлайн и инспектор к исходным размерам",
        "Restore media pool, monitor, timeline and inspector to their original sizes",
    ),
    ("top.hotkeys", "Горячие клавиши…", "Keyboard shortcuts…"),
    (
        "top.workspace_scale",
        "Рабочее пространство и масштаб…",
        "Workspace and scale…",
    ),
    (
        "top.reset_layout_nx",
        "Сбросить компоновку NexoraStudio",
        "Reset NexoraStudio layout",
    ),
    ("top.menu_help", "Справка", "Help"),
    (
        "top.help_hotkeys_note",
        "Горячие клавиши настраиваются в окне настроек.",
        "Keyboard shortcuts are configured in the settings window.",
    ),
    (
        "top.ws_montage_hint",
        "Страница «Монтаж»: медиатека, монитор и таймлайн",
        "Timeline page: media pool, monitor and timeline",
    ),
    (
        "top.ws_color_hint",
        "Страница «Цвет»: цветокоррекция клипа",
        "Color page: clip correction",
    ),
    ("top.ws_sound_hint", "Страница «Звук»: микшер дорожек", "Sound page: track mixer"),
    (
        "top.ws_export_hint",
        "Страница «Экспорт»: рендер видео",
        "Export page: video rendering",
    ),
    ("top.current_project_hover", "Текущий проект", "Current project"),
    ("top.ws_color_tab", "Цвет", "Color"),
    ("top.ws_sound_tab", "Звук", "Sound"),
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
