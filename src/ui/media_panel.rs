//! Медиатека редактора: материалы проекта, проводник, бины и карточки
//! материалов. Методы — на `KadrixApp` из корня.

use crate::*;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;

fn category_text(lang: i18n::Lang, category: MaterialCategory) -> &'static str {
    i18n::tr(
        lang,
        match category {
            MaterialCategory::Video => "media.cat_video",
            MaterialCategory::Audio => "media.cat_audio",
            MaterialCategory::Graphics => "media.cat_graphics",
            MaterialCategory::Titles => "media.cat_titles",
            MaterialCategory::TransitionsEffects => "media.cat_transitions",
            MaterialCategory::ColorLut => "media.cat_lut",
            MaterialCategory::Favorites => "media.cat_favorites",
        },
    )
}

fn sort_text(lang: i18n::Lang, sort: MaterialSort) -> &'static str {
    i18n::tr(
        lang,
        match sort {
            MaterialSort::Name => "media.sort_name",
            MaterialSort::Date => "media.sort_date",
            MaterialSort::Duration => "media.sort_duration",
            MaterialSort::Size => "media.sort_size",
        },
    )
}

fn view_text(lang: i18n::Lang, view: MediaView) -> &'static str {
    i18n::tr(
        lang,
        match view {
            MediaView::Grid => "media.view_grid",
            MediaView::List => "media.view_list",
            MediaView::Compact => "media.view_compact",
        },
    )
}

impl KadrixApp {
    pub(crate) fn draw_media_panel_ui(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(self.t("media.title"))
                    .size(14.0)
                    .strong(),
            );
            ui.label(
                egui::RichText::new(format!(
                    "{} {}",
                    self.media.len(),
                    i18n::plural(
                        lang,
                        self.media.len() as u64,
                        ("файл", "файла", "файлов"),
                        "file",
                        "files"
                    )
                ))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(icons::FOLDER_PLUS).min_size(Vec2::new(28.0, 28.0)))
                    .on_hover_text(self.t("media.import_folder_hover"))
                    .clicked()
                {
                    self.choose_media_folder();
                }
                if ui
                    .add(egui::Button::new(icons::FOLDER_OPEN).min_size(Vec2::new(28.0, 28.0)))
                    .on_hover_text(self.t("media.import_files_hover"))
                    .clicked()
                {
                    self.choose_media();
                }
            });
        });
        ui.horizontal(|ui| {
            let library = egui::Button::new(self.t("media.tab_library"))
                .fill(if !self.browser_tab {
                    theme::ACCENT
                } else {
                    Color32::TRANSPARENT
                })
                .min_size(Vec2::new(0.0, 28.0));
            if ui.add(library).clicked() {
                self.browser_tab = false;
                self.show_transitions_tab = false;
            }
            let explorer = egui::Button::new(format!(
                "{} {}",
                icons::FOLDER,
                self.t("media.tab_explorer")
            ))
            .fill(if self.browser_tab {
                theme::ACCENT
            } else {
                Color32::TRANSPARENT
            })
            .min_size(Vec2::new(0.0, 28.0));
            if ui.add(explorer).clicked() {
                self.browser_tab = true;
                self.show_transitions_tab = false;
            }
            let transitions_btn = egui::Button::new(self.t("media.tab_transitions"))
                .fill(if self.show_transitions_tab {
                    theme::ACCENT
                } else {
                    Color32::TRANSPARENT
                })
                .min_size(Vec2::new(0.0, 28.0));
            if ui.add(transitions_btn).clicked() {
                self.show_transitions_tab = !self.show_transitions_tab;
            }
        });
        if self.show_transitions_tab {
            self.draw_transitions_tab(ui);
            return;
        }
        if !self.browser_tab {
            egui::ComboBox::from_id_salt("material-category")
                .selected_text(category_text(lang, self.material_category))
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for (category, _) in MaterialCategory::ALL {
                        ui.selectable_value(
                            &mut self.material_category,
                            category,
                            category_text(lang, category),
                        );
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut self.material_search)
                    .hint_text(i18n::tr(lang, "media.search_hint"))
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(self.t("media.sort_label"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
                egui::ComboBox::from_id_salt("material-sort")
                    .selected_text(sort_text(lang, self.material_sort))
                    .show_ui(ui, |ui| {
                        for (sort, _) in MaterialSort::ALL {
                            ui.selectable_value(
                                &mut self.material_sort,
                                sort,
                                sort_text(lang, sort),
                            );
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
                        self.t("media.sort_asc_hover")
                    } else {
                        self.t("media.sort_desc_hover")
                    })
                    .clicked()
                {
                    self.material_sort_asc = !self.material_sort_asc;
                }
            });
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(self.t("media.view_label"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
                for (view, _) in MediaView::ALL {
                    let button = egui::Button::new(view_text(lang, view))
                        .fill(if self.media_view == view {
                            theme::ACCENT
                        } else {
                            Color32::TRANSPARENT
                        })
                        .min_size(Vec2::new(0.0, 24.0));
                    if ui.add(button).clicked() {
                        self.media_view = view;
                    }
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
                        .unwrap_or_else(|| self.t("media.all_materials").to_owned()),
                    None => self.t("media.all_materials").to_owned(),
                };
                egui::ComboBox::from_id_salt("material-bin")
                    .selected_text(bin_label)
                    .width((ui.available_width() - 58.0).max(60.0))
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                self.active_bin.is_none(),
                                self.t("media.all_materials"),
                            )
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
                        if ui.button(self.t("media.new_bin_from_filter")).clicked() {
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
                        .on_hover_text(self.t("media.rename_bin_hover"))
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
                        .on_hover_text(self.t("media.delete_bin_hover"))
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
                    egui::RichText::new(self.t("media.bins_hint"))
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
                        if ui.button(self.t("media.save")).clicked() {
                            let name = self.rename_bin_text.trim().to_owned();
                            if name.is_empty() {
                                self.status = self.t("media.bin_name_empty").into();
                            } else if let Some(index) =
                                self.active_bin.filter(|i| *i < self.bins.len())
                            {
                                self.remember_edit();
                                self.bins[index].name = name;
                                self.renaming_bin = false;
                                self.project_dirty = true;
                            }
                        }
                        if ui.button(self.t("media.cancel")).clicked() {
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
                        ui.label(format!(
                            "{}{}{}{}",
                            self.t("media.delete_bin_label"),
                            self.t("media.quote_open"),
                            name,
                            self.t("media.delete_bin_suffix")
                        ));
                        if ui.button(self.t("media.delete")).clicked() {
                            if let Some(index) = self.active_bin.filter(|i| *i < self.bins.len()) {
                                self.remember_edit();
                                self.bins.remove(index);
                            }
                            self.active_bin = None;
                            self.pending_delete_bin = false;
                            self.project_dirty = true;
                        }
                        if ui.button(self.t("media.cancel")).clicked() {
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
                        format!("{} {}", icons::HOUSE, self.t("media.home")),
                        std::env::var_os("HOME").map(PathBuf::from),
                    ),
                    (
                        format!("{} {}", icons::VIDEO_CAMERA, self.t("media.videos_dir")),
                        dirs_video(),
                    ),
                    (
                        format!("{} {}", icons::DOWNLOAD_SIMPLE, self.t("media.downloads")),
                        dirs_downloads(),
                    ),
                    (
                        format!("{} {}", icons::MUSIC_NOTES, self.t("media.music")),
                        dirs_music(),
                    ),
                    (
                        format!("{} {}", icons::IMAGE, self.t("media.images")),
                        dirs_pictures(),
                    ),
                    (
                        format!("{} {}", icons::FOLDER_OPEN, self.t("media.projects_folder")),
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
                    .button(format!("{} {}", icons::ARROW_LEFT, self.t("media.back")))
                    .on_hover_text(self.t("media.back_hover"))
                    .clicked()
                {
                    if let Some(parent) = self.browser_path.parent() {
                        self.open_browser_folder(parent.to_path_buf());
                    }
                }
                if ui.button(self.t("media.refresh")).clicked() {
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
                            if entry.is_dir && ui.button(self.t("media.open_folder")).clicked() {
                                self.open_browser_folder(entry.path.clone());
                                ui.close_menu();
                            }
                            if is_media_path(&entry.path)
                                && ui.button(self.t("media.import_to_project")).clicked()
                            {
                                self.probe_paths(vec![entry.path.clone()]);
                                ui.close_menu();
                            }
                        });
                    }
                    if let Some(hint) = browser_empty_hint(
                        &self.browser_path,
                        shown,
                        self.browser_scan_in_flight,
                        lang,
                    ) {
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
                    if let Some(hint) = browser_empty_hint(
                        &self.browser_path,
                        shown,
                        self.browser_scan_in_flight,
                        lang,
                    ) {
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
                    egui::RichText::new(self.t("media.hint_video"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
            }
            MaterialCategory::Audio => {
                ui.label(
                    egui::RichText::new(self.t("media.hint_audio"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
            }
            MaterialCategory::Graphics => {
                ui.label(
                    egui::RichText::new(self.t("media.hint_graphics"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
            }
            MaterialCategory::Titles => {
                ui.label(self.t("media.hint_titles"));
            }
            MaterialCategory::TransitionsEffects => self.draw_material_effects(ui),
            MaterialCategory::ColorLut => {
                ui.label(self.t("media.hint_color"));
                ui.label(self.t("media.hint_lut"));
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
                    "{} {} {}",
                    self.t("media.in_project_label"),
                    visible_count,
                    i18n::plural(
                        lang,
                        visible_count as u64,
                        ("материал", "материала", "материалов"),
                        "material",
                        "materials"
                    )
                ))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
            );
            if ui.ctx().input(|input| !input.raw.hovered_files.is_empty()) {
                ui.colored_label(
                    Color32::from_rgb(97, 209, 231),
                    self.t("media.drop_import_hint"),
                );
            }
            if visible_count == 0 {
                ui.label(if category == MaterialCategory::Favorites {
                    self.t("media.empty_favorites")
                } else if self.media.is_empty() {
                    self.t("media.empty_project")
                } else {
                    self.t("media.empty_category")
                });
            }
            egui::ScrollArea::vertical()
                .id_salt("project_media")
                .show(ui, |ui| {
                    let mut ids: Vec<u64> = self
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
                                && (query.is_empty()
                                    || asset.name().to_lowercase().contains(&query))
                        })
                        .map(|asset| asset.id)
                        .collect();
                    self.sort_material_ids(&mut ids);
                    let view = self.media_view;
                    if view == MediaView::Grid {
                        let cols = media_grid_columns(ui.available_width());
                        let gap = 6.0;
                        let card_w = ((ui.available_width() - gap * (cols as f32 - 1.0))
                            / cols as f32)
                            .max(80.0);
                        for chunk in ids.chunks(cols) {
                            ui.horizontal(|ui| {
                                for id in chunk {
                                    let Some(asset) =
                                        self.media.iter().find(|asset| asset.id == *id).cloned()
                                    else {
                                        continue;
                                    };
                                    self.draw_media_item(ui, *id, asset, view, card_w);
                                    ui.add_space(gap);
                                }
                            });
                            ui.add_space(4.0);
                        }
                    } else {
                        for id in ids {
                            let Some(asset) =
                                self.media.iter().find(|asset| asset.id == id).cloned()
                            else {
                                continue;
                            };
                            self.draw_media_item(ui, id, asset, view, 0.0);
                            ui.add_space(4.0);
                        }
                    }
                });
        }
    }

    /// Один материал медиатеки в выбранном режиме: сетка,
    /// список или компакт. Общие взаимодействия: выбор кликом,
    /// добавление двойным кликом или кнопкой «+», drag в таймлайн
    /// и бины, звезда избранного, контекстное меню; скраб
    /// миниатюры при наведении — в сетке и списке.
    fn draw_media_item(
        &mut self,
        ui: &mut egui::Ui,
        id: u64,
        asset: Media,
        mode: MediaView,
        card_width: f32,
    ) {
        let selected = self.selected_media == Some(id);
        let avail_w = ui.available_width();
        let (card, response) = match mode {
            MediaView::Grid => {
                let w = card_width.max(80.0);
                let h = (w - 12.0) * 9.0 / 16.0 + 48.0;
                ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag())
            }
            MediaView::List => {
                ui.allocate_exact_size(Vec2::new(avail_w, 96.0), Sense::click_and_drag())
            }
            MediaView::Compact => {
                ui.allocate_exact_size(Vec2::new(avail_w, 36.0), Sense::click_and_drag())
            }
        };
        let fill = if selected {
            theme::CARD_SELECTED
        } else if response.hovered() {
            theme::BORDER
        } else {
            theme::BG_RAISED
        };
        ui.painter().rect_filled(card, 4.0, fill);
        let thumb = match mode {
            MediaView::Grid => Rect::from_min_size(
                card.min + Vec2::new(6.0, 6.0),
                Vec2::new(card.width() - 12.0, (card.width() - 12.0) * 9.0 / 16.0),
            ),
            MediaView::List => {
                Rect::from_min_size(card.min + Vec2::new(6.0, 6.0), Vec2::new(100.0, 56.0))
            }
            MediaView::Compact => {
                Rect::from_min_size(card.min + Vec2::new(4.0, 4.5), Vec2::new(48.0, 27.0))
            }
        };
        ui.painter().rect_filled(thumb, 2.0, theme::BG_APP);
        let hover_pos = ui.input(|input| input.pointer.hover_pos());
        let hovered_bucket =
            if mode != MediaView::Compact && asset.has_video && asset.duration > 0.0 {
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
            .or_else(|| {
                self.media_thumbnails
                    .get(&id)
                    .and_then(|frames| frames.first())
            });
        if let Some(texture) = texture {
            ui.painter().image(
                texture.id(),
                thumb,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            ui.painter().text(
                thumb.center(),
                Align2::CENTER_CENTER,
                if asset.has_video {
                    icons::FILM_STRIP
                } else {
                    icons::WAVEFORM
                },
                FontId::proportional(if mode == MediaView::Compact {
                    12.0
                } else {
                    22.0
                }),
                Color32::from_gray(125),
            );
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
        let truncate = |raw: &str, max_chars: usize| -> String {
            if raw.chars().count() > max_chars {
                let keep: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
                format!("{keep}…")
            } else {
                raw.to_owned()
            }
        };
        let (favorite_rect, add_rect) = match mode {
            MediaView::Grid => {
                let info_x = card.left() + 6.0;
                let name_y = thumb.bottom() + 15.0;
                let name_max = ((card.width() - 12.0) / 6.5).max(4.0) as usize;
                ui.painter().text(
                    Pos2::new(info_x, name_y),
                    Align2::LEFT_CENTER,
                    truncate(&asset.name(), name_max),
                    FontId::proportional(12.0),
                    theme::TEXT_PRIMARY,
                );
                let meta = if asset.has_video {
                    format!(
                        "{}×{}  ·  {}",
                        asset.width,
                        asset.height,
                        format_duration(asset.duration)
                    )
                } else {
                    format!(
                        "{}  ·  {}",
                        self.t("media.audio_label"),
                        format_duration(asset.duration)
                    )
                };
                ui.painter().text(
                    Pos2::new(info_x, name_y + 16.0),
                    Align2::LEFT_CENTER,
                    meta,
                    FontId::proportional(11.0),
                    theme::TEXT_SECONDARY,
                );
                let fav = Rect::from_min_size(
                    Pos2::new(card.right() - 30.0, card.top() + 4.0),
                    Vec2::new(24.0, 24.0),
                );
                let add = Rect::from_min_size(
                    Pos2::new(card.right() - 30.0, card.bottom() - 30.0),
                    Vec2::new(24.0, 24.0),
                );
                (fav, add)
            }
            MediaView::List => {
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
                ui.painter().text(
                    Pos2::new(info_x, card.top() + 17.0),
                    Align2::LEFT_CENTER,
                    display_name,
                    FontId::proportional(13.0),
                    theme::TEXT_PRIMARY,
                );
                let kind = if asset.has_video {
                    format!(
                        "{}×{}  ·  {}",
                        asset.width,
                        asset.height,
                        format_duration(asset.duration)
                    )
                } else {
                    format!(
                        "{}  ·  {}",
                        self.t("media.audio_label"),
                        format_duration(asset.duration)
                    )
                };
                ui.painter().text(
                    Pos2::new(info_x, card.top() + 39.0),
                    Align2::LEFT_CENTER,
                    kind,
                    FontId::proportional(12.0),
                    theme::TEXT_SECONDARY,
                );
                let tracks = format!(
                    "{} {}   {} {}",
                    if asset.has_video {
                        icons::CHECK
                    } else {
                        icons::MINUS
                    },
                    self.t("media.video_label"),
                    if asset.has_audio {
                        icons::CHECK
                    } else {
                        icons::MINUS
                    },
                    self.t("media.audio_label")
                );
                ui.painter().text(
                    Pos2::new(info_x, card.top() + 60.0),
                    Align2::LEFT_CENTER,
                    tracks,
                    FontId::proportional(12.0),
                    theme::TEXT_SECONDARY,
                );
                let bin_count = self.bin_membership_count(id);
                if bin_count > 0 {
                    ui.painter().text(
                        Pos2::new(info_x, card.top() + 79.0),
                        Align2::LEFT_CENTER,
                        format!("{} {bin_count}", self.t("media.in_bins_label")),
                        FontId::proportional(11.0),
                        theme::TEXT_SECONDARY,
                    );
                }
                let fav = Rect::from_min_size(
                    Pos2::new(card.right() - 34.0, card.top() + 4.0),
                    Vec2::new(28.0, 28.0),
                );
                let add = Rect::from_min_size(
                    Pos2::new(card.right() - 34.0, card.bottom() - 33.0),
                    Vec2::new(28.0, 28.0),
                );
                (fav, add)
            }
            MediaView::Compact => {
                let info_x = thumb.right() + 8.0;
                let name_max = ((card.width() - 150.0 - info_x) / 6.5).max(4.0) as usize;
                ui.painter().text(
                    Pos2::new(info_x, card.center().y),
                    Align2::LEFT_CENTER,
                    truncate(&asset.name(), name_max),
                    FontId::proportional(12.0),
                    theme::TEXT_PRIMARY,
                );
                ui.painter().text(
                    Pos2::new(card.right() - 64.0, card.center().y),
                    Align2::RIGHT_CENTER,
                    format_duration(asset.duration),
                    FontId::proportional(11.0),
                    theme::TEXT_SECONDARY,
                );
                let fav = Rect::from_min_size(
                    Pos2::new(card.right() - 56.0, card.top() + 7.0),
                    Vec2::new(22.0, 22.0),
                );
                let add = Rect::from_min_size(
                    Pos2::new(card.right() - 28.0, card.top() + 7.0),
                    Vec2::new(22.0, 22.0),
                );
                (fav, add)
            }
        };
        let star = ui.interact(
            favorite_rect,
            ui.id().with(("fav-media", id)),
            Sense::click(),
        );
        ui.painter().text(
            favorite_rect.center(),
            Align2::CENTER_CENTER,
            icons::STAR,
            FontId::proportional(16.0),
            if asset.favorite {
                Color32::from_rgb(245, 197, 66)
            } else {
                theme::TEXT_SECONDARY
            },
        );
        if star
            .on_hover_text(if asset.favorite {
                self.t("media.fav_remove")
            } else {
                self.t("media.fav_add")
            })
            .clicked()
        {
            if let Some(item) = self.media.iter_mut().find(|item| item.id == id) {
                item.favorite = !item.favorite;
            }
            self.project_dirty = true;
        }
        let add_rect = Rect::from_min_size(
            Pos2::new(card.right() - 34.0, card.bottom() - 33.0),
            Vec2::new(28.0, 28.0),
        );
        let add = ui.interact(add_rect, ui.id().with(("add-media", id)), Sense::click());
        ui.painter().rect_filled(
            add_rect,
            3.0,
            if add.hovered() {
                theme::ADD_CLIP_HOVER
            } else {
                theme::ADD_CLIP
            },
        );
        ui.painter().text(
            add_rect.center(),
            Align2::CENTER_CENTER,
            icons::PLUS,
            FontId::proportional(16.0),
            Color32::WHITE,
        );
        if add.clicked() {
            self.add_media_to_timeline(id, 0, self.playhead);
        }
        if response.clicked() {
            self.select_source_media(id);
        }
        if response.double_clicked() {
            self.select_source_media(id);
            self.add_media_to_timeline(id, 0, self.playhead);
        }
        if response.drag_started() {
            self.media_drag = Some(id);
        }
        if response.dragged() {
            if let Some(ptr) = response.interact_pointer_pos() {
                let ghost =
                    Rect::from_min_size(ptr - Vec2::new(60.0, 12.0), Vec2::new(200.0, 24.0));
                let layer = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    ui.id().with(("media-drag-ghost", id)),
                ));
                layer.rect_filled(ghost, 4.0, Color32::from_black_alpha(165));
                layer.text(
                    ghost.center(),
                    Align2::CENTER_CENTER,
                    asset.name(),
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
        }
        response.context_menu(|ui| {
            if ui.button(self.t("media.open_source")).clicked() {
                self.select_source_media(id);
                ui.close_menu();
            }
            if ui.button(self.t("media.add_v1a1")).clicked() {
                self.add_media_to_timeline(id, 0, self.playhead);
                ui.close_menu();
            }
            if ui.button(self.t("media.create_track_add")).clicked() {
                if asset.has_video && self.video_tracks < 3 {
                    self.add_video_track();
                    self.add_media_to_timeline(id, self.video_tracks - 1, self.playhead);
                } else if !asset.has_video && self.audio_tracks < 3 {
                    self.add_audio_track();
                    self.add_media_to_timeline(id, self.audio_tracks - 1, self.playhead);
                } else {
                    self.status = self.t("media.track_limit").into();
                }
                ui.close_menu();
            }
            if asset.has_video && ui.button(self.t("media.create_proxy")).clicked() {
                self.start_proxy_generation(id, false);
                ui.close_menu();
            }
            ui.menu_button(self.t("media.bins_menu"), |ui| {
                let bin_states: Vec<(usize, String, bool)> = self
                    .bins
                    .iter()
                    .enumerate()
                    .map(|(index, bin)| (index, bin.name.clone(), bin.media_ids.contains(&id)))
                    .collect();
                if bin_states.is_empty() {
                    ui.label(self.t("media.no_bins"));
                }
                for (index, name, member) in bin_states {
                    let label = if member {
                        format!(
                            "{} {} — {}",
                            icons::CHECK,
                            name,
                            self.t("media.bin_remove_suffix")
                        )
                    } else {
                        format!("{} — {}", name, self.t("media.bin_add_suffix"))
                    };
                    if ui.button(label).clicked() {
                        self.remember_edit();
                        bin_toggle_membership(&mut self.bins, index, id);
                        self.project_dirty = true;
                        ui.close_menu();
                    }
                }
                ui.separator();
                if ui.button(self.t("media.new_bin_with_media")).clicked() {
                    self.remember_edit();
                    self.bins.push(MediaBin {
                        name: next_bin_name(&self.bins),
                        media_ids: vec![id],
                    });
                    self.project_dirty = true;
                    ui.close_menu();
                }
            });
            if ui.button(self.t("media.show_in_folder")).clicked() {
                reveal_in_file_manager(&asset.path);
                ui.close_menu();
            }
            if ui.button(self.t("media.remove_from_project")).clicked() {
                self.request_media_removal(id);
                ui.close_menu();
            }
        });
        if response.drag_stopped() && self.media_drag == Some(id) { /* таймлайн обработает отпускание */
        }
    }

    fn draw_material_effects(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        let selected_video_clip = self.selected_clip.and_then(|id| {
            let index = self.clips.iter().position(|clip| clip.id == id)?;
            let has_video = self
                .media
                .iter()
                .any(|asset| asset.id == self.clips[index].media_id && asset.has_video);
            has_video.then_some((id, index))
        });
        ui.label(egui::RichText::new(self.t("media.clip_effects")).strong());
        if let Some((clip_id, index)) = selected_video_clip {
            let original = self.clips[index].effect;
            let mut effect = original;
            egui::ComboBox::from_id_salt(("library-clip-effect", clip_id))
                .selected_text(effect.label_for(lang))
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
                        ui.selectable_value(&mut effect, value, value.label_for(lang));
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
                    egui::Slider::new(&mut intensity, 0.0..=1.0)
                        .text(self.t("media.effect_strength")),
                )
                .changed()
            {
                self.remember_edit_coalesced();
                self.clips[index].effect_intensity = intensity as f64;
                self.seek_timeline();
            }
        } else {
            ui.label(self.t("media.select_video_clip_hint"));
        }
        ui.label(
            egui::RichText::new(self.t("media.effects_note"))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
        ui.separator();
        ui.label(egui::RichText::new(self.t("media.tab_transitions")).strong());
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
            if ui.button(self.t("media.setup_transition_v1")).clicked() {
                self.selected_clip = Some(next_id);
                self.selected_transition = Some(next_id);
            }
        } else {
            ui.label(self.t("media.transition_hint"));
        }
    }
}

impl KadrixApp {
    fn draw_transitions_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(50));
        ui.label(
            egui::RichText::new(self.t("media.transitions_tab_hint"))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(4.0);
        let time = ui.ctx().input(|input| input.time);
        let phase = (time * 0.35) % 1.0;
        let progress = if phase < 0.5 {
            phase * 2.0
        } else {
            2.0 - phase * 2.0
        };
        let tile_w = ((ui.available_width() - 6.0) / 2.0).max(80.0);
        for pair in crate::media::TransitionKind::ALL.chunks(2) {
            ui.horizontal(|ui| {
                for &kind in pair {
                    let (tile, response) =
                        ui.allocate_exact_size(Vec2::new(tile_w, 74.0), Sense::click_and_drag());
                    let bg = if response.hovered() || response.dragged() {
                        theme::CARD_SELECTED
                    } else {
                        theme::BG_RAISED
                    };
                    ui.painter().rect_filled(tile, 5.0, bg);
                    let inner = Rect::from_min_size(
                        tile.min + Vec2::new(8.0, 8.0),
                        Vec2::new(tile_w - 16.0, 38.0),
                    );
                    paint_transition_tile(ui.painter(), inner, kind, progress);
                    ui.painter().text(
                        Pos2::new(tile.center().x, tile.bottom() - 11.0),
                        Align2::CENTER_CENTER,
                        kind.label_for(lang),
                        FontId::proportional(12.0),
                        theme::TEXT_PRIMARY,
                    );
                    if response.drag_started() {
                        self.transition_drag = Some(kind);
                    }
                    if response.clicked() {
                        self.apply_transition_kind(kind);
                    }
                    if response.dragged() {
                        if let Some(ptr) = response.interact_pointer_pos() {
                            let ghost = Rect::from_min_size(
                                ptr - Vec2::new(50.0, 12.0),
                                Vec2::new(140.0, 24.0),
                            );
                            let layer = ui.ctx().layer_painter(egui::LayerId::new(
                                egui::Order::Foreground,
                                ui.id().with(("transition-drag-ghost", kind as u8)),
                            ));
                            layer.rect_filled(ghost, 4.0, Color32::from_black_alpha(165));
                            layer.text(
                                ghost.center(),
                                Align2::CENTER_CENTER,
                                kind.label_for(lang),
                                FontId::proportional(12.0),
                                Color32::WHITE,
                            );
                        }
                    }
                    ui.add_space(6.0);
                }
            });
            ui.add_space(6.0);
        }
    }
}

fn paint_transition_tile(
    painter: &egui::Painter,
    rect: Rect,
    kind: crate::media::TransitionKind,
    p: f64,
) {
    use crate::media::TransitionKind as Tk;
    let a = Color32::from_rgb(66, 104, 156);
    let b = Color32::from_rgb(206, 122, 62);
    let mix = |from: Color32, to: Color32, t: f64| -> Color32 {
        let t = t.clamp(0.0, 1.0);
        let channel = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t).round() as u8;
        Color32::from_rgb(
            channel(from.r(), to.r()),
            channel(from.g(), to.g()),
            channel(from.b(), to.b()),
        )
    };
    let clipped = painter.with_clip_rect(rect);
    let w = rect.width();
    let h = rect.height();
    match kind {
        Tk::Crossfade => {
            clipped.rect_filled(rect, 3.0, a);
            clipped.rect_filled(
                rect,
                3.0,
                Color32::from_rgba_unmultiplied(
                    b.r(),
                    b.g(),
                    b.b(),
                    (p.clamp(0.0, 1.0) * 255.0) as u8,
                ),
            );
        }
        Tk::DipBlack => {
            let col = if p < 0.5 {
                mix(Color32::BLACK, a, 1.0 - 2.0 * p)
            } else {
                mix(Color32::BLACK, b, 2.0 * p - 1.0)
            };
            clipped.rect_filled(rect, 3.0, col);
        }
        Tk::DipWhite => {
            let col = if p < 0.5 {
                mix(a, Color32::WHITE, 2.0 * p)
            } else {
                mix(Color32::WHITE, b, 2.0 * p - 1.0)
            };
            clipped.rect_filled(rect, 3.0, col);
        }
        Tk::WipeLeft => {
            clipped.rect_filled(rect, 3.0, a);
            let bw = w * p as f32;
            clipped.rect_filled(
                Rect::from_min_size(Pos2::new(rect.right() - bw, rect.top()), Vec2::new(bw, h)),
                0.0,
                b,
            );
        }
        Tk::WipeRight => {
            clipped.rect_filled(rect, 3.0, a);
            let bw = w * p as f32;
            clipped.rect_filled(Rect::from_min_size(rect.min, Vec2::new(bw, h)), 0.0, b);
        }
        Tk::SlideLeft => {
            clipped.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.left() - w * p as f32, rect.top()),
                    Vec2::new(w, h),
                ),
                0.0,
                a,
            );
            clipped.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.left() + w * (1.0 - p) as f32, rect.top()),
                    Vec2::new(w, h),
                ),
                0.0,
                b,
            );
        }
        Tk::SlideRight => {
            clipped.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.left() + w * p as f32, rect.top()),
                    Vec2::new(w, h),
                ),
                0.0,
                a,
            );
            clipped.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.left() - w * (1.0 - p) as f32, rect.top()),
                    Vec2::new(w, h),
                ),
                0.0,
                b,
            );
        }
    }
    clipped.rect_stroke(
        rect,
        3.0,
        Stroke::new(1.0, theme::BORDER),
        egui::StrokeKind::Inside,
    );
}
