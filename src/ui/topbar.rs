//! Верхняя панель редактора: главное меню и видимые вкладки страниц
//! «Монтаж / Цвет / Звук / Экспорт». Методы — на `KadrixApp` из корня.

use crate::media::PreviewTarget;
use crate::*;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;
use std::sync::atomic::Ordering;

impl KadrixApp {
    pub(crate) fn draw_menu_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("main_menu_bar")
            .exact_height(44.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(12, 4)),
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
                    if ui
                        .button(egui::RichText::new("Команды (Ctrl+K)").size(13.5))
                        .clicked()
                    {
                        self.open_command_palette();
                    }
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
                            let mut media_visible = self.workspace == Workspace::Montage
                                || self.dock_state.as_ref().is_some_and(|state| {
                                    state.find_tab(&EditorDockTab::Media).is_some()
                                });
                            if ui
                                .add_enabled(
                                    self.workspace != Workspace::Montage,
                                    egui::Checkbox::new(&mut media_visible, "Медиатека"),
                                )
                                .on_hover_text("На странице «Монтаж» медиатека всегда видна")
                                .changed()
                            {
                                let state = self.dock_state.get_or_insert_with(|| {
                                    default_editor_dock_state(
                                        &self.editor_settings,
                                        ui.ctx().screen_rect().size(),
                                    )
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
                                    default_editor_dock_state(
                                        &self.editor_settings,
                                        ui.ctx().screen_rect().size(),
                                    )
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
                            if ui
                                .button("Сбросить расположение панелей")
                                .on_hover_text("Вернуть медиатеку, монитор, таймлайн и инспектор к исходным размерам")
                                .clicked()
                            {
                                self.reset_editor_layout(ui.ctx().screen_rect().size());
                                ui.close_menu();
                            }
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
                                self.reset_editor_layout(ui.ctx().screen_rect().size());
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
                        },
                    );
                    ui.separator();
                    for (workspace, icon, label) in Workspace::ALL {
                        let selected = self.workspace == workspace;
                        let button = egui::Button::new(format!("{icon}  {label}"))
                            .fill(if selected {
                                theme::ACCENT
                            } else {
                                Color32::TRANSPARENT
                            })
                            .min_size(Vec2::new(0.0, 32.0));
                        let hint = match workspace {
                            Workspace::Montage => {
                                "Страница «Монтаж»: медиатека, монитор и таймлайн"
                            }
                            Workspace::Color => "Страница «Цвет»: цветокоррекция клипа",
                            Workspace::Sound => "Страница «Звук»: микшер дорожек",
                            Workspace::Export => "Страница «Экспорт»: рендер видео",
                        };
                        if ui.add(button).on_hover_text(hint).clicked() {
                            self.set_workspace(workspace);
                        }
                    }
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
}
