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
