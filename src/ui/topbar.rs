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
                    .on_hover_text(self.t("top.app_tagline"));
                    ui.separator();
                    if ui
                        .button(egui::RichText::new(self.t("top.commands")).size(13.5))
                        .clicked()
                    {
                        self.open_command_palette();
                    }
                    ui.separator();
                    ui.menu_button(
                        egui::RichText::new(format!(
                            "{}  {}",
                            icons::FILE,
                            self.t("top.menu_file")
                        ))
                        .size(13.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                        |ui| {
                            if ui
                                .button(format!("{}  {}", icons::FOLDER, self.t("top.projects")))
                                .clicked()
                            {
                                self.return_to_projects(ctx);
                                ui.close_menu();
                            }
                            ui.label(format!(
                                "{} · {}",
                                self.project_name,
                                if self.saving_project {
                                    self.t("top.saving")
                                } else if self.project_dirty {
                                    self.t("top.modified")
                                } else {
                                    self.t("top.saved")
                                }
                            ));
                            ui.separator();
                            if ui
                                .button(format!(
                                    "{}  {}",
                                    icons::FOLDER_PLUS,
                                    self.t("top.import_media")
                                ))
                                .clicked()
                            {
                                self.choose_media();
                                ui.close_menu();
                            }
                            if ui.button(self.t("top.open_project")).clicked() {
                                self.open_project();
                                ui.close_menu();
                            }
                            if ui
                                .button(format!(
                                    "{}  {}",
                                    icons::FLOPPY_DISK,
                                    self.t("top.save_project")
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
                                    egui::Button::new(format!(
                                        "{}  {}",
                                        icons::EXPORT,
                                        self.t("top.export_mp4")
                                    )),
                                )
                                .on_hover_text(if can_export {
                                    self.t("top.export_hover_ok")
                                } else {
                                    self.t("vw.hint_add_video")
                                });
                            if export.clicked() {
                                self.choose_export();
                                ui.close_menu();
                            }
                            if self.exporting {
                                ui.separator();
                                if ui.button(self.t("export.cancel")).clicked() {
                                    self.export_cancel.store(true, Ordering::Release);
                                    self.status = self.t("export.cancel_status").into();
                                    ui.close_menu();
                                }
                            }
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!(
                            "{}  {}",
                            icons::ARROW_COUNTER_CLOCKWISE,
                            self.t("top.menu_edit")
                        ))
                        .size(13.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                        |ui| {
                            if ui.button(self.t("top.undo")).clicked() {
                                self.undo();
                                ui.close_menu();
                            }
                            if ui.button(self.t("top.redo")).clicked() {
                                self.redo();
                                ui.close_menu();
                            }
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!(
                            "{}  {}",
                            icons::SCISSORS,
                            self.t("top.menu_montage")
                        ))
                        .size(13.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                        |ui| {
                            ui.menu_button(self.t("top.timeline_tools"), |ui| {
                                if ui.button(self.t("top.split_clip")).clicked() {
                                    self.split_selected();
                                    ui.close_menu();
                                }
                                if ui.button(self.t("top.delete_clip")).clicked() {
                                    self.delete_selected();
                                    ui.close_menu();
                                }
                                if ui.button(self.t("top.ripple_delete_clip")).clicked() {
                                    self.ripple_delete_selected();
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui
                                    .button(if self.snapping {
                                        format!("{} {}", icons::CHECK, self.t("top.snap_on"))
                                    } else {
                                        self.t("top.snap_off").to_string()
                                    })
                                    .clicked()
                                {
                                    self.snapping = !self.snapping;
                                    ui.close_menu();
                                }
                                if ui.button(self.t("top.fit_timeline")).clicked() {
                                    self.timeline_offset = 0.0;
                                    let duration = self.timeline_duration().max(1.0);
                                    self.zoom = (8.0 / duration as f32).clamp(0.25, 20.0);
                                    ui.close_menu();
                                }
                            });
                            ui.menu_button(self.t("top.playback_menu"), |ui| {
                                let is_playing = if self.active_preview == PreviewTarget::Source {
                                    self.source_playing
                                } else {
                                    self.playing
                                };
                                if ui
                                    .button(if is_playing {
                                        self.t("top.pause")
                                    } else {
                                        self.t("top.play")
                                    })
                                    .clicked()
                                {
                                    self.toggle_active_playback();
                                    ui.close_menu();
                                }
                                if ui
                                    .button(format!(
                                        "{} {}",
                                        icons::ARROW_LEFT,
                                        self.t("top.frame_back")
                                    ))
                                    .clicked()
                                {
                                    self.stop_playback();
                                    self.playhead = (self.playhead - 1.0 / self.fps).max(0.0);
                                    self.seek_timeline();
                                    ui.close_menu();
                                }
                                if ui
                                    .button(format!(
                                        "{} {}",
                                        icons::ARROW_RIGHT,
                                        self.t("top.frame_fwd")
                                    ))
                                    .clicked()
                                {
                                    self.stop_playback();
                                    self.playhead += 1.0 / self.fps;
                                    self.seek_timeline();
                                    ui.close_menu();
                                }
                            });
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!(
                            "{}  {}",
                            icons::SIDEBAR,
                            self.t("top.menu_view")
                        ))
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
                                    egui::Checkbox::new(
                                        &mut media_visible,
                                        self.t("top.media_pool"),
                                    ),
                                )
                                .on_hover_text(self.t("top.media_pool_montage_hover"))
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
                            if ui
                                .checkbox(&mut inspector_visible, self.t("insp.ws_inspector"))
                                .changed()
                            {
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
                            let single_monitor_label = self.t("top.single_monitor");
                            changed |= ui
                                .checkbox(
                                    &mut self.editor_settings.single_viewer,
                                    single_monitor_label,
                                )
                                .changed();
                            if changed {
                                self.mark_editor_settings_changed();
                            }
                            ui.separator();
                            if ui
                                .button(self.t("top.reset_panels"))
                                .on_hover_text(self.t("top.reset_panels_hover"))
                                .clicked()
                            {
                                self.reset_editor_layout(ui.ctx().screen_rect().size());
                                ui.close_menu();
                            }
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!(
                            "{}  {}",
                            icons::GEAR,
                            self.t("settings.title")
                        ))
                        .size(13.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                        |ui| {
                            if ui.button(self.t("top.hotkeys")).clicked() {
                                self.settings_window_open = true;
                                ui.close_menu();
                            }
                            if ui.button(self.t("top.workspace_scale")).clicked() {
                                self.settings_window_open = true;
                                ui.close_menu();
                            }
                            if ui.button(self.t("top.reset_layout_nx")).clicked() {
                                self.reset_editor_layout(ui.ctx().screen_rect().size());
                                ui.close_menu();
                            }
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!(
                            "{}  {}",
                            icons::INFO,
                            self.t("top.menu_help")
                        ))
                        .size(13.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                        |ui| {
                            ui.label(self.t("top.app_tagline"));
                            ui.label(self.t("top.help_hotkeys_note"));
                        },
                    );
                    ui.separator();
                    for (workspace, icon, _) in Workspace::ALL {
                        let label = match workspace {
                            Workspace::Montage => self.t("vw.tab_timeline"),
                            Workspace::Color => self.t("top.ws_color_tab"),
                            Workspace::Sound => self.t("top.ws_sound_tab"),
                            Workspace::Export => self.t("insp.ws_export"),
                        };
                        let selected = self.workspace == workspace;
                        let button = egui::Button::new(format!("{icon}  {label}"))
                            .fill(if selected {
                                theme::ACCENT
                            } else {
                                Color32::TRANSPARENT
                            })
                            .min_size(Vec2::new(0.0, 32.0));
                        let hint = match workspace {
                            Workspace::Montage => self.t("top.ws_montage_hint"),
                            Workspace::Color => self.t("top.ws_color_hint"),
                            Workspace::Sound => self.t("top.ws_sound_hint"),
                            Workspace::Export => self.t("top.ws_export_hint"),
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
                    .on_hover_text(self.t("top.current_project_hover"));
                });
            });
    }
}
