//! Страница «Экспорт»: формат, пресеты, очередь рендера, замер
//! громкости и результат. Методы — на `KadrixApp` из корня.

use crate::*;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::thread;

impl KadrixApp {
    pub(crate) fn draw_export_workspace_ui(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().button_padding = Vec2::new(9.0, 5.0);
        let has_video = self.has_exportable_video();
        ui.label(egui::RichText::new(self.t("export.title")).strong());
        ui.label(
            egui::RichText::new(self.t("export.intro"))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new(self.t("export.format")).strong())
            .default_open(true)
            .show(ui, |ui| {
                let (out_w, out_h) =
                    export_dimensions(self.export_preset, (self.width, self.height));
                ui.label(self.t("export.container"));
                ui.label(format!(
                    "{} {out_w}×{out_h} · {} FPS",
                    self.t("export.video_label"),
                    format_fps_rate(self.export_fps_override.unwrap_or(self.fps))
                ));
                ui.horizontal(|ui| {
                    ui.label(self.t("export.fps_label"));
                    let mut override_value = self.export_fps_override;
                    egui::ComboBox::from_id_salt("export_fps")
                        .selected_text(match override_value {
                            Some(value) => format!("{} FPS", format_fps_rate(value)),
                            None => format!(
                                "{} ({})",
                                self.t("export.as_project"),
                                format_fps_rate(self.fps)
                            ),
                        })
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    override_value.is_none(),
                                    self.t("export.as_project"),
                                )
                                .clicked()
                            {
                                override_value = None;
                            }
                            for (label, value) in [
                                ("23.976", 24000.0 / 1001.0),
                                ("24", 24.0),
                                ("25", 25.0),
                                ("29.97", 30000.0 / 1001.0),
                                ("30", 30.0),
                                ("50", 50.0),
                                ("59.94", 60000.0 / 1001.0),
                                ("60", 60.0),
                            ] {
                                let is_current = override_value
                                    .map(|current| (current - value).abs() < 1e-9)
                                    .unwrap_or(false);
                                if ui
                                    .selectable_label(is_current, format!("{label} FPS"))
                                    .clicked()
                                {
                                    override_value = Some(value);
                                }
                            }
                        });
                    if override_value != self.export_fps_override {
                        self.export_fps_override = override_value;
                    }
                });
                ui.label(self.t("export.audio_info"));
                ui.label(self.t("export.layers_info"));
            });
        egui::CollapsingHeader::new(egui::RichText::new(self.t("export.params")).strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.label(self.t("export.profile"));
                let (fast_label, balanced_label, quality_label) = (
                    self.t("export.profile_fast"),
                    self.t("export.profile_balanced"),
                    self.t("export.profile_quality"),
                );
                let profile_label = |profile: media::RenderProfile| match profile {
                    media::RenderProfile::Fast => fast_label,
                    media::RenderProfile::Balanced => balanced_label,
                    media::RenderProfile::Quality => quality_label,
                };
                egui::ComboBox::from_id_salt("render_profile")
                    .selected_text(profile_label(self.render_profile))
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for profile in [
                            media::RenderProfile::Fast,
                            media::RenderProfile::Balanced,
                            media::RenderProfile::Quality,
                        ] {
                            if ui
                                .selectable_value(
                                    &mut self.render_profile,
                                    profile,
                                    profile_label(profile),
                                )
                                .clicked()
                            {
                                self.export_platform_preset = 0;
                            }
                        }
                    });
                ui.label(
                    egui::RichText::new(self.t("export.profile_hint"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                ui.label(self.t("export.platform_preset"));
                let none_manual = self.t("export.none_manual");
                let platform_text = match platform_export_preset(self.export_platform_preset) {
                    Some((name, (w, h), _)) => format!("{name} — {w}×{h}"),
                    None => none_manual.to_owned(),
                };
                egui::ComboBox::from_id_salt("export_platform_preset")
                    .selected_text(platform_text)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.export_platform_preset,
                            0,
                            none_manual,
                        );
                        for (index, (name, dims, profile)) in
                            PLATFORM_EXPORT_PRESETS.iter().enumerate()
                        {
                            let label = format!("{name} — {}×{}", dims.0, dims.1);
                            if ui
                                .selectable_value(
                                    &mut self.export_platform_preset,
                                    index + 1,
                                    label,
                                )
                                .clicked()
                            {
                                self.export_preset = Some(*dims);
                                self.render_profile = *profile;
                            }
                        }
                    });
                ui.label(
                    egui::RichText::new(self.t("export.preset_hint"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                if !self.vaapi_probe_started {
                    self.vaapi_probe_started = true;
                    let slot = self.vaapi_probe.clone();
                    let repaint = self.repaint_context.clone();
                    thread::spawn(move || {
                        let available = media::vaapi_usable();
                        if let Ok(mut value) = slot.lock() {
                            *value = Some(available);
                        }
                        wake_gui(&repaint);
                    });
                }
                let vaapi_state = self.vaapi_probe.lock().map(|value| *value).unwrap_or(None);
                let vaapi_label = self.t("export.vaapi");
                let _ = ui.add_enabled(
                    vaapi_state == Some(true),
                    egui::Checkbox::new(&mut self.use_vaapi, vaapi_label),
                );
                match vaapi_state {
                    Some(true) => {
                        ui.label(
                            egui::RichText::new(self.t("export.vaapi_ok"))
                                .size(12.0)
                                .color(theme::TEXT_SECONDARY),
                        );
                    }
                    Some(false) => {
                        ui.label(
                            egui::RichText::new(self.t("export.vaapi_no"))
                                .size(12.0)
                                .color(theme::TEXT_SECONDARY),
                        );
                    }
                    None => {
                        ui.ctx().request_repaint();
                        ui.label(self.t("export.vaapi_checking"));
                    }
                }
                ui.add_space(6.0);
                ui.label(self.t("export.resolution"));
                let project_res_label = self.t("export.project_res");
                let preset_text = match self.export_preset {
                    None => format!(
                        "{} ({}×{})",
                        project_res_label,
                        self.width,
                        self.height
                    ),
                    Some((w, h)) => format!("{w}×{h}"),
                };
                egui::ComboBox::from_id_salt("export_preset")
                    .selected_text(preset_text)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(
                                &mut self.export_preset,
                                None,
                                format!(
                                    "{} ({}×{})",
                                    project_res_label,
                                    self.width,
                                    self.height
                                ),
                            )
                            .clicked()
                        {
                            self.export_platform_preset = 0;
                        }
                        for preset in [(1920, 1080), (1280, 720), (854, 480)] {
                            if ui
                                .selectable_value(
                                    &mut self.export_preset,
                                    Some(preset),
                                    format!("{}×{}", preset.0, preset.1),
                                )
                                .clicked()
                            {
                                self.export_platform_preset = 0;
                            }
                        }
                    });
                ui.label(
                    egui::RichText::new(self.t("export.resolution_hint"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
            });
        egui::CollapsingHeader::new(egui::RichText::new(self.t("export.render")).strong())
            .default_open(true)
            .show(ui, |ui| {
                if ui
                    .add_enabled(
                        !self.loudness_measuring,
                        egui::Button::new(self.t("export.measure")),
                    )
                    .clicked()
                {
                    self.loudness_measuring = true;
                    let clips = self.clips.clone();
                    let assets = self.media.clone();
                    let tracks = self.tracks.clone();
                    let video_tracks = self.video_tracks;
                    let audio_tracks = self.audio_tracks;
                    let master_volume = self.master_volume;
                    let tx = self.events_tx.clone();
                    let repaint = self.repaint_context.clone();
                    self.status = self.t("export.measuring_status").into();
                    thread::spawn(move || {
                        let result = media::measure_timeline_loudness(
                            &clips,
                            &assets,
                            video_tracks,
                            audio_tracks,
                            &tracks,
                            master_volume,
                        );
                        let _ = tx.send(AppEvent::LoudnessMeasured(result));
                        wake_gui(&repaint);
                    });
                }
                if self.loudness_measuring {
                    ui.label(self.t("export.measuring"));
                }
                if let Some(report) = &self.loudness_report {
                    ui.label(format!(
                        "{} {:.1} LUFS · {} {:.1} dBTP · LRA {:.1} LU",
                        self.t("export.integrated_label"),
                        report.integrated_lufs,
                        self.t("export.true_peak_label"),
                        report.true_peak_dbtp,
                        report.lra_lu
                    ));
                }
                ui.label(
                    egui::RichText::new(self.t("export.loudness_hint"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                if ui
                    .add_enabled(
                        !self.exporting
                            && !self.export_choosing
                            && self.pending_export_path.is_none()
                            && has_video,
                        egui::Button::new(self.t("export.choose_render")),
                    )
                    .clicked()
                {
                    self.export_choose_for_queue = false;
                    self.choose_export();
                }
                if ui
                    .add_enabled(
                        !self.export_choosing && self.pending_export_path.is_none() && has_video,
                        egui::Button::new(self.t("export.queue_add")),
                    )
                    .clicked()
                {
                    self.export_choose_for_queue = true;
                    self.choose_export();
                }
                if self.export_choosing {
                    ui.label(self.t("export.choose_hint"));
                }
                if self.exporting {
                    ui.ctx().request_repaint();
                    let fraction = self
                        .export_progress
                        .lock()
                        .map(|progress| *progress)
                        .unwrap_or(0.0);
                    if fraction > 0.001 {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {:.0}%",
                                self.t("export.rendering_label"),
                                fraction * 100.0
                            ))
                            .strong(),
                        );
                        ui.add(
                            egui::ProgressBar::new(fraction.clamp(0.0, 1.0) as f32)
                                .desired_width(ui.available_width()),
                        );
                    } else {
                        ui.label(self.t("export.render_started_hint"));
                    }
                    if let Some(started) = self.export_started_at {
                        ui.label(format!(
                            "{} {}",
                            self.t("export.elapsed_label"),
                            format_export_elapsed(started.elapsed().as_secs_f64())
                        ));
                    }
                    if ui.button(self.t("export.cancel")).clicked() {
                        self.export_cancel.store(true, Ordering::Release);
                        self.status = self.t("export.cancel_status").into();
                    }
                }
                if !has_video {
                    ui.label(self.t("export.no_video_hint"));
                }
            });
        if !self.export_queue.is_empty() {
            egui::CollapsingHeader::new(egui::RichText::new(self.t("export.queue")).strong())
                .default_open(true)
                .show(ui, |ui| {
                    let items: Vec<(usize, String, String, ExportJobStatus)> = self
                        .export_queue
                        .iter()
                        .enumerate()
                        .map(|(index, item)| {
                            let name = item
                                .path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_else(|| item.path.display().to_string());
                            (index, name, item.label.clone(), item.status.clone())
                        })
                        .collect();
                    let rendering_fraction = if self.exporting {
                        self.export_progress
                            .lock()
                            .map(|progress| *progress)
                            .unwrap_or(0.0)
                    } else {
                        0.0
                    };
                    for (index, name, label, status) in items {
                        let status_text = match &status {
                            ExportJobStatus::Pending => self.t("export.status_pending").to_owned(),
                            ExportJobStatus::Rendering => {
                                format!(
                                    "{} ({:.0}%)",
                                    self.t("export.status_rendering"),
                                    rendering_fraction * 100.0
                                )
                            }
                            ExportJobStatus::Done => self.t("export.status_done").to_owned(),
                            ExportJobStatus::Canceled => {
                                self.t("export.status_canceled").to_owned()
                            }
                            ExportJobStatus::Failed(error) => {
                                format!("{} {error}", self.t("export.status_error"))
                            }
                        };
                        ui.horizontal(|ui| {
                            ui.label(format!("{status_text} · {name} · {label}"));
                            if status == ExportJobStatus::Pending
                                && ui.button(self.t("export.remove")).clicked()
                            {
                                self.export_queue.remove(index);
                                self.status = format!("{} {name}", self.t("export.removed_status"));
                            }
                        });
                    }
                    let has_finished = self.export_queue.iter().any(|item| {
                        !matches!(
                            item.status,
                            ExportJobStatus::Pending | ExportJobStatus::Rendering
                        )
                    });
                    if has_finished && ui.button(self.t("export.clear_finished")).clicked() {
                        self.export_queue.retain(|item| {
                            matches!(
                                item.status,
                                ExportJobStatus::Pending | ExportJobStatus::Rendering
                            )
                        });
                    }
                });
        }
        egui::CollapsingHeader::new(egui::RichText::new(self.t("export.result")).strong())
            .default_open(true)
            .show(ui, |ui| {
                if let Some(path) = self.last_export_path.clone().filter(|p| p.is_file()) {
                    ui.label(format!(
                        "{} {}",
                        self.t("export.done_file_label"),
                        path.display()
                    ));
                    let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    ui.label(format!(
                        "{} {:.1} {}",
                        self.t("export.size_label"),
                        bytes as f64 / 1_000_000.0,
                        self.t("export.size_mb")
                    ));
                    ui.horizontal(|ui| {
                        if ui.button(self.t("export.open_file")).clicked() {
                            if let Err(error) = Command::new("xdg-open").arg(&path).spawn() {
                                self.status = format!("{} {error}", self.t("export.open_failed"));
                            }
                        }
                        if ui.button(self.t("export.show_folder")).clicked() {
                            reveal_in_file_manager(&path);
                        }
                    });
                } else {
                    ui.label(
                        egui::RichText::new(self.t("export.no_result_hint"))
                            .size(12.0)
                            .color(theme::TEXT_SECONDARY),
                    );
                }
            });
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
    }
}
