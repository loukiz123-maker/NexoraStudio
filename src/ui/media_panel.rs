//! Медиатека редактора: материалы проекта, проводник, бины и карточки
//! материалов. Методы — на `KadrixApp` из корня.

use crate::*;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;

impl KadrixApp {
    pub(crate) fn draw_media_panel_ui(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Материалы").size(14.0).strong());
            ui.label(
                egui::RichText::new(format!(
                    "{} {}",
                    self.media.len(),
                    plural_ru(self.media.len() as u64, "файл", "файла", "файлов")
                ))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(icons::FOLDER_PLUS).min_size(Vec2::new(28.0, 28.0)))
                    .on_hover_text(
                        "Импортировать медиафайлы из папки (исходники на диске не изменяются)",
                    )
                    .clicked()
                {
                    self.choose_media_folder();
                }
                if ui
                    .add(egui::Button::new(icons::FOLDER_OPEN).min_size(Vec2::new(28.0, 28.0)))
                    .on_hover_text("Выбрать видео-, аудио- и графические файлы…")
                    .clicked()
                {
                    self.choose_media();
                }
            });
        });
        ui.horizontal(|ui| {
            let library = egui::Button::new("Библиотека")
                .fill(if !self.browser_tab {
                    theme::ACCENT
                } else {
                    Color32::TRANSPARENT
                })
                .min_size(Vec2::new(0.0, 28.0));
            if ui.add(library).clicked() {
                self.browser_tab = false;
            }
            let explorer = egui::Button::new(format!("{} Проводник", icons::FOLDER))
                .fill(if self.browser_tab {
                    theme::ACCENT
                } else {
                    Color32::TRANSPARENT
                })
                .min_size(Vec2::new(0.0, 28.0));
            if ui.add(explorer).clicked() {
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
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Сортировка:")
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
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
                    .add(egui::Button::new(direction_icon).min_size(Vec2::new(28.0, 28.0)))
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
                        .add(
                            egui::Button::new(icons::PENCIL_SIMPLE).min_size(Vec2::new(28.0, 28.0)),
                        )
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
                        .add(egui::Button::new(icons::TRASH).min_size(Vec2::new(28.0, 28.0)))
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
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
                for index in 0..self.bins.len() {
                    let (name, count) = (
                        self.bins[index].name.clone(),
                        self.bins[index].media_ids.len(),
                    );
                    let response =
                        ui.allocate_response(Vec2::new(ui.available_width(), 28.0), Sense::click());
                    if self.active_bin == Some(index) {
                        ui.painter()
                            .rect_filled(response.rect, 3.0, theme::BG_RAISED);
                    }
                    ui.painter().text(
                        response.rect.left_center() + Vec2::new(6.0, 0.0),
                        Align2::LEFT_CENTER,
                        format!("{name} · {count}"),
                        FontId::proportional(12.0),
                        if self.active_bin == Some(index) {
                            theme::TEXT_PRIMARY
                        } else {
                            theme::TEXT_SECONDARY
                        },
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
                        if ui.button(label).clicked() {
                            self.open_browser_folder(folder);
                        }
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui
                    .button(format!("{} Назад", icons::ARROW_LEFT))
                    .on_hover_text("Перейти в родительскую папку")
                    .clicked()
                {
                    if let Some(parent) = self.browser_path.parent() {
                        self.open_browser_folder(parent.to_path_buf());
                    }
                }
                if ui.button("Обновить").clicked() {
                    self.request_browser_scan();
                }
            });
            ui.label(
                egui::RichText::new(self.browser_path.display().to_string())
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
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
                            Vec2::new(ui.available_width(), 28.0),
                            Sense::click_and_drag(),
                        );
                        ui.painter().text(
                            response.rect.left_center() + Vec2::new(6.0, 0.0),
                            Align2::LEFT_CENTER,
                            label,
                            FontId::proportional(12.0),
                            theme::TEXT_PRIMARY,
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
                                .size(12.0)
                                .color(theme::TEXT_SECONDARY),
                        );
                    }
                });
        } else {
            ui.label(
                egui::RichText::new(self.browser_path.display().to_string())
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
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
                        let response = ui.allocate_response(
                            Vec2::new(ui.available_width(), 28.0),
                            Sense::click(),
                        );
                        ui.painter().text(
                            response.rect.left_center() + Vec2::new(6.0, 0.0),
                            Align2::LEFT_CENTER,
                            label,
                            FontId::proportional(12.0),
                            theme::TEXT_PRIMARY,
                        );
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
                                .size(12.0)
                                .color(theme::TEXT_SECONDARY),
                        );
                    }
                });
        }
        ui.separator();
        match self.material_category {
            MaterialCategory::Video => {
                ui.label(
                    egui::RichText::new(
                        "Видео и изображения проекта. Двойной клик по карточке добавляет клип на таймлайн.",
                    )
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
            }
            MaterialCategory::Audio => {
                ui.label(
                    egui::RichText::new(
                        "Аудиофайлы проекта: выбранный файл можно прослушать в мониторе источника.",
                    )
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
            }
            MaterialCategory::Graphics => {
                ui.label(
                    egui::RichText::new(
                        "Статичные изображения импортируются как обычный материал и показываются в категории «Мои видео и изображения».",
                    )
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
            }
            MaterialCategory::Titles => {
                ui.label(
                    "Текстовые титры создаются в инспекторе выбранного клипа (текст и размер).",
                );
            }
            MaterialCategory::TransitionsEffects => self.draw_material_effects(ui),
            MaterialCategory::ColorLut => {
                ui.label("Яркость, контраст, насыщенность и Lift/Gamma/Gain настраиваются на странице «Цвет».");
                ui.label("Импорт файлов .cube пока не поддерживается.");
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
                egui::RichText::new(format!(
                    "В проекте · {} {}",
                    visible_count,
                    plural_ru(visible_count as u64, "материал", "материала", "материалов")
                ))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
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
                let fill = if selected { theme::CARD_SELECTED } else if response.hovered() { theme::BORDER } else { theme::BG_RAISED };
                ui.painter().rect_filled(card, 4.0, fill);
                let thumb = Rect::from_min_size(card.min + Vec2::new(6.0, 6.0), Vec2::new(100.0, 56.0));
                ui.painter().rect_filled(thumb, 2.0, theme::BG_APP);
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
                let name_max_chars = ((card.right() - 40.0 - info_x) / 6.5).max(4.0) as usize;
                let raw_name = asset.name();
                let display_name = if raw_name.chars().count() > name_max_chars {
                    let keep: String = raw_name
                        .chars()
                        .take(name_max_chars.saturating_sub(1))
                        .collect();
                    format!("{keep}…")
                } else {
                    raw_name
                };
                ui.painter().text(Pos2::new(info_x, card.top() + 17.0), Align2::LEFT_CENTER, display_name, FontId::proportional(13.0), theme::TEXT_PRIMARY);
                let kind = if asset.has_video { format!("{}×{}  ·  {}", asset.width, asset.height, format_duration(asset.duration)) } else { format!("Аудио  ·  {}", format_duration(asset.duration)) };
                ui.painter().text(Pos2::new(info_x, card.top() + 39.0), Align2::LEFT_CENTER, kind, FontId::proportional(12.0), theme::TEXT_SECONDARY);
                let tracks = format!("{} Видео   {} Аудио", if asset.has_video { icons::CHECK } else { icons::MINUS }, if asset.has_audio { icons::CHECK } else { icons::MINUS });
                ui.painter().text(Pos2::new(info_x, card.top() + 60.0), Align2::LEFT_CENTER, tracks, FontId::proportional(12.0), theme::TEXT_SECONDARY);
                let bin_count = self.bin_membership_count(id);
                if bin_count > 0 {
                    ui.painter().text(Pos2::new(info_x, card.top() + 79.0), Align2::LEFT_CENTER, format!("В бинах: {bin_count}"), FontId::proportional(11.0), theme::TEXT_SECONDARY);
                }
                let favorite_rect = Rect::from_min_size(Pos2::new(card.right() - 34.0, card.top() + 4.0), Vec2::new(28.0, 28.0));
                let star = ui.interact(favorite_rect, ui.id().with(("fav-media", id)), Sense::click());
                ui.painter().text(favorite_rect.center(), Align2::CENTER_CENTER, icons::STAR, FontId::proportional(16.0), if asset.favorite { Color32::from_rgb(245, 197, 66) } else { theme::TEXT_SECONDARY });
                if star.on_hover_text(if asset.favorite { "Убрать из избранного" } else { "Добавить в избранное" }).clicked() {
                    if let Some(item) = self.media.iter_mut().find(|item| item.id == id) { item.favorite = !item.favorite; }
                    self.project_dirty = true;
                }
                let add_rect = Rect::from_min_size(Pos2::new(card.right() - 34.0, card.bottom() - 33.0), Vec2::new(28.0, 28.0));
                let add = ui.interact(add_rect, ui.id().with(("add-media", id)), Sense::click());
                ui.painter().rect_filled(add_rect, 3.0, if add.hovered() { theme::ADD_CLIP_HOVER } else { theme::ADD_CLIP });
                ui.painter().text(add_rect.center(), Align2::CENTER_CENTER, icons::PLUS, FontId::proportional(16.0), Color32::WHITE);
                if add.clicked() { self.add_media_to_timeline(id, 0, self.playhead); }
                if response.clicked() { self.select_source_media(id); }
                if response.double_clicked() { self.select_source_media(id); self.add_media_to_timeline(id, 0, self.playhead); }
                if response.drag_started() { self.media_drag = Some(id); }
                if response.dragged() {
                    if let Some(ptr) = response.interact_pointer_pos() {
                        let ghost = Rect::from_min_size(
                            ptr - Vec2::new(60.0, 12.0),
                            Vec2::new(200.0, 24.0),
                        );
                        let layer = ui.ctx().layer_painter(egui::LayerId::new(
                            egui::Order::Foreground,
                            ui.id().with(("media-drag-ghost", id)),
                        ));
                        layer.rect_filled(ghost, 4.0, Color32::from_black_alpha(165));
                        layer.text(ghost.center(), Align2::CENTER_CENTER, asset.name(), FontId::proportional(12.0), Color32::WHITE);
                    }
                }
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
                        self.request_media_removal(id);
                        ui.close_menu();
                    }
                });
                if response.drag_stopped() && self.media_drag == Some(id) { /* таймлайн обработает отпускание */ }
                ui.add_space(4.0);
            }
        });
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
        ui.label(egui::RichText::new("Эффекты клипа").strong());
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
        ui.label(egui::RichText::new("Список содержит только реализованные эффекты; выбор сохраняется в проекте и учитывается при рендере.").size(12.0).color(theme::TEXT_SECONDARY));
        ui.separator();
        ui.label(egui::RichText::new("Переходы").strong());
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
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
    }
}
