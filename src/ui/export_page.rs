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
        ui.label(egui::RichText::new("Экспорт MP4").strong());
        ui.label(
            egui::RichText::new(
                "Рендер выполняется системный FFmpeg в фоне; готовый файл появляется только после успешного завершения.",
            )
            .size(12.0)
            .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new("Формат").strong())
            .default_open(true)
            .show(ui, |ui| {
                let (out_w, out_h) =
                    export_dimensions(self.export_preset, (self.width, self.height));
                ui.label("Контейнер: MP4 (H.264, AAC)");
                ui.label(format!(
                    "Видео: {out_w}×{out_h} · {} FPS",
                    format_fps_rate(self.export_fps_override.unwrap_or(self.fps))
                ));
                ui.horizontal(|ui| {
                    ui.label("Частота экспорта:");
                    let mut override_value = self.export_fps_override;
                    egui::ComboBox::from_id_salt("export_fps")
                        .selected_text(match override_value {
                            Some(value) => format!("{} FPS", format_fps_rate(value)),
                            None => format!("Как в проекте ({})", format_fps_rate(self.fps)),
                        })
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(override_value.is_none(), "Как в проекте")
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
                ui.label("Аудио: AAC · 48 кГц · 192 кбит/с");
                ui.label("Слои: V1 снизу, V2 и V3 поверх; звук — с учётом mute/solo, громкостей дорожек и мастера.");
            });
        egui::CollapsingHeader::new(egui::RichText::new("Параметры").strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.label("Профиль кодирования");
                egui::ComboBox::from_id_salt("render_profile")
                    .selected_text(self.render_profile.label())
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
                                    profile.label(),
                                )
                                .clicked()
                            {
                                self.export_platform_preset = 0;
                            }
                        }
                    });
                ui.label(
                    egui::RichText::new(
                        "Быстрый профиль выбран по умолчанию, чтобы меньше загружать систему при экспорте 1080p.",
                    )
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                ui.label("Платформенный пресет");
                let platform_text = match platform_export_preset(self.export_platform_preset) {
                    Some((name, (w, h), _)) => format!("{name} — {w}×{h}"),
                    None => "Нет (вручную)".to_owned(),
                };
                egui::ComboBox::from_id_salt("export_platform_preset")
                    .selected_text(platform_text)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.export_platform_preset,
                            0,
                            "Нет (вручную)",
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
                    egui::RichText::new(
                        "Пресет задаёт разрешение и профиль кодирования. Контейнер всегда MP4 (H.264 + AAC 192 кбит/с).",
                    )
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
                let vaapi_state = self
                    .vaapi_probe
                    .lock()
                    .map(|value| *value)
                    .unwrap_or(None);
                let _ = ui.add_enabled(
                    vaapi_state == Some(true),
                    egui::Checkbox::new(
                        &mut self.use_vaapi,
                        "Аппаратное ускорение VA-API (декод и кодирование)",
                    ),
                );
                match vaapi_state {
                    Some(true) => {
                        ui.label(
                            egui::RichText::new(
                                "Доступно: рендер-узел /dev/dri найден, а пробные декодирование и кодирование VA-API прошли успешно. Вместо CRF используется постоянный QP по профилю кодирования.",
                            )
                            .size(12.0)
                            .color(theme::TEXT_SECONDARY),
                        );
                    }
                    Some(false) => {
                        ui.label(
                            egui::RichText::new(
                                "Недоступно: нет рендер-узла /dev/dri, энкодера h264_vaapi или пробное декодирование/кодирование не прошло — всё останется программным.",
                            )
                            .size(12.0)
                            .color(theme::TEXT_SECONDARY),
                        );
                    }
                    None => {
                        ui.ctx().request_repaint();
                        ui.label("Проверка доступности VA-API…");
                    }
                }
                ui.add_space(6.0);
                ui.label("Разрешение вывода");
                let preset_text = match self.export_preset {
                    None => format!("Проектное ({}×{})", self.width, self.height),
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
                                format!("Проектное ({}×{})", self.width, self.height),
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
                    egui::RichText::new(
                        "Кадр масштабируется в выбранное разрешение; при несовпадении сторон добавляются чёрные поля.",
                    )
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
            });
        egui::CollapsingHeader::new(egui::RichText::new("Рендер").strong())
            .default_open(true)
            .show(ui, |ui| {
                if ui
                    .add_enabled(
                        !self.loudness_measuring,
                        egui::Button::new("Измерить громкость таймлайна"),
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
                    self.status = "Замер громкости таймлайна…".into();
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
                    ui.label("Выполняется офлайн-замер громкости таймлайна…");
                }
                if let Some(report) = &self.loudness_report {
                    ui.label(format!(
                        "Интегрированная громкость: {:.1} LUFS · истинный пик {:.1} dBTP · LRA {:.1} LU",
                        report.integrated_lufs, report.true_peak_dbtp, report.lra_lu
                    ));
                }
                ui.label(
                    egui::RichText::new(
                        "Замер офлайн, по аудиомиксу таймлайна с учётом mute/solo, громкостей дорожек и мастера. Живой индикатор уровня во время воспроизведения — на странице «Звук».",
                    )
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
                        egui::Button::new("Выбрать файл и начать рендер"),
                    )
                    .clicked()
                {
                    self.export_choose_for_queue = false;
                    self.choose_export();
                }
                if ui
                    .add_enabled(
                        !self.export_choosing && self.pending_export_path.is_none() && has_video,
                        egui::Button::new("Добавить в очередь экспорта"),
                    )
                    .clicked()
                {
                    self.export_choose_for_queue = true;
                    self.choose_export();
                }
                if self.export_choosing {
                    ui.label("Выберите место сохранения в диалоге…");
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
                            egui::RichText::new(format!("Рендер: {:.0}%", fraction * 100.0))
                                .strong(),
                        );
                        ui.add(
                            egui::ProgressBar::new(fraction.clamp(0.0, 1.0) as f32)
                                .desired_width(ui.available_width()),
                        );
                    } else {
                        ui.label(
                            "Рендер начался, прогресс появится после первых обработанных кадров…",
                        );
                    }
                    if let Some(started) = self.export_started_at {
                        ui.label(format!(
                            "Прошло: {}",
                            format_export_elapsed(started.elapsed().as_secs_f64())
                        ));
                    }
                    if ui.button("Отменить экспорт").clicked() {
                        self.export_cancel.store(true, Ordering::Release);
                        self.status =
                            "Останавливаем экспорт и удаляем только временный файл…".into();
                    }
                }
                if !has_video {
                    ui.label("Добавьте доступный видеоклип на дорожку V1–V3.");
                }
            });
        if !self.export_queue.is_empty() {
            egui::CollapsingHeader::new(egui::RichText::new("Очередь экспорта").strong())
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
                            ExportJobStatus::Pending => "ожидает".to_owned(),
                            ExportJobStatus::Rendering => {
                                format!("рендерится ({:.0}%)", rendering_fraction * 100.0)
                            }
                            ExportJobStatus::Done => "готов".to_owned(),
                            ExportJobStatus::Canceled => "отменён".to_owned(),
                            ExportJobStatus::Failed(error) => format!("ошибка: {error}"),
                        };
                        ui.horizontal(|ui| {
                            ui.label(format!("{status_text} · {name} · {label}"));
                            if status == ExportJobStatus::Pending && ui.button("Убрать").clicked()
                            {
                                self.export_queue.remove(index);
                                self.status = format!("Задание убрано из очереди: {name}");
                            }
                        });
                    }
                    let has_finished = self.export_queue.iter().any(|item| {
                        !matches!(
                            item.status,
                            ExportJobStatus::Pending | ExportJobStatus::Rendering
                        )
                    });
                    if has_finished && ui.button("Очистить завершённые").clicked()
                    {
                        self.export_queue.retain(|item| {
                            matches!(
                                item.status,
                                ExportJobStatus::Pending | ExportJobStatus::Rendering
                            )
                        });
                    }
                });
        }
        egui::CollapsingHeader::new(egui::RichText::new("Результат").strong())
            .default_open(true)
            .show(ui, |ui| {
                if let Some(path) = self.last_export_path.clone().filter(|p| p.is_file()) {
                    ui.label(format!("Готовый файл: {}", path.display()));
                    let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    ui.label(format!("Размер: {:.1} МБ", bytes as f64 / 1_000_000.0));
                    ui.horizontal(|ui| {
                        if ui.button("Открыть файл").clicked() {
                            if let Err(error) = Command::new("xdg-open").arg(&path).spawn() {
                                self.status = format!("Не удалось открыть экспорт: {error}");
                            }
                        }
                        if ui.button("Показать в папке").clicked() {
                            reveal_in_file_manager(&path);
                        }
                    });
                } else {
                    ui.label(
                        egui::RichText::new(
                            "Готового экспорта в этой сессии пока нет. Существующий файл на диске рендер не перезаписывает до успешного завершения.",
                        )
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
