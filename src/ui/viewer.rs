//! Монитор: вкладки «Монтаж»/«Источник», видео и транспортная строка
//! под видео. Методы — на `KadrixApp` из корня.

use crate::media::PreviewTarget;
use crate::*;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;

impl KadrixApp {
    pub(crate) fn draw_viewer_panel_ui(&mut self, ui: &mut egui::Ui) {
        let source_media = self
            .selected_media
            .and_then(|id| self.media.iter().find(|asset| asset.id == id))
            .cloned();
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(
                    self.active_preview == PreviewTarget::Timeline,
                    format!("{} Монтаж", icons::FILM_STRIP),
                )
                .on_hover_text("Показать смонтированный таймлайн")
                .clicked()
                && self.active_preview != PreviewTarget::Timeline
            {
                if self.editor_settings.single_viewer {
                    self.stop_source_playback();
                }
                self.active_preview = PreviewTarget::Timeline;
                self.seek_timeline();
            }
            if ui
                .selectable_label(
                    self.active_preview == PreviewTarget::Source,
                    format!("{} Источник", icons::FOLDER_OPEN),
                )
                .on_hover_text("Показать выбранный исходник с его In/Out")
                .clicked()
                && self.active_preview != PreviewTarget::Source
            {
                if self.editor_settings.single_viewer {
                    self.stop_playback();
                }
                self.active_preview = PreviewTarget::Source;
                if let Some(asset) = source_media.as_ref().filter(|asset| asset.has_video) {
                    self.request_frame(
                        PreviewTarget::Source,
                        asset.path.clone(),
                        self.source_playhead,
                        None,
                    );
                }
            }
            ui.separator();
            ui.label("Качество:");
            let quality_label = match self.editor_settings.preview_quality.as_str() {
                "full" => "Полное",
                "half" => "1/2",
                "quarter" => "1/4",
                _ => "Авто",
            };
            let mut quality_changed = false;
            egui::ComboBox::from_id_salt("preview-quality")
                .selected_text(quality_label)
                .show_ui(ui, |ui| {
                    for (value, label) in [
                        ("auto", "Авто"),
                        ("full", "Полное"),
                        ("half", "1/2"),
                        ("quarter", "1/4"),
                    ] {
                        if ui
                            .selectable_label(self.editor_settings.preview_quality == value, label)
                            .clicked()
                        {
                            self.editor_settings.preview_quality = value.to_owned();
                            self.editor_settings_dirty = true;
                            quality_changed = true;
                        }
                    }
                });
            if quality_changed {
                if self.playing {
                    self.playback_clip_ids.clear();
                    self.playback_audio_clip_ids.clear();
                    self.playback_audio_volumes.clear();
                    self.audio_restart_requested = true;
                    self.clear_next_playback();
                    self.start_playback_for_cursor();
                } else {
                    self.seek_timeline();
                }
            }
            if self.active_preview == PreviewTarget::Source {
                ui.separator();
                if let Some(asset) = source_media.as_ref() {
                    let play_button = if self.source_playing {
                        icons::PAUSE
                    } else {
                        icons::PLAY
                    };
                    if ui
                        .add_sized([34.0, 28.0], egui::Button::new(play_button))
                        .on_hover_text(if self.source_playing {
                            "Остановить предпросмотр источника"
                        } else {
                            "Воспроизвести источник"
                        })
                        .clicked()
                    {
                        if self.source_playing {
                            self.stop_source_playback();
                        } else if asset.has_audio || asset.has_video {
                            self.play_source_media(
                                asset.clone(),
                                self.source_playhead,
                                (self.source_out - self.source_playhead).max(0.1),
                            );
                        }
                    }
                    let source_loop_button = ui
                        .add_sized(
                            [34.0, 28.0],
                            egui::Button::new(icons::REPEAT).fill(if self.loop_source {
                                theme::ACCENT
                            } else {
                                Color32::TRANSPARENT
                            }),
                        )
                        .on_hover_text("Зацикленное воспроизведение источника (In–Out)");
                    if source_loop_button.clicked() {
                        self.loop_source = !self.loop_source;
                    }
                    let mut at = self.source_playhead.clamp(0.0, asset.duration);
                    let slider_width = (ui.available_width() - 310.0).max(80.0);
                    if ui
                        .add_sized(
                            [slider_width, 24.0],
                            egui::Slider::new(&mut at, 0.0..=asset.duration).show_value(false),
                        )
                        .changed()
                    {
                        self.stop_source_playback();
                        self.source_playhead = at;
                        if asset.has_video {
                            self.request_frame(PreviewTarget::Source, asset.path.clone(), at, None);
                        }
                    }
                    let source_timecode_response = ui.add(
                        egui::TextEdit::singleline(&mut self.source_timecode_text)
                            .desired_width(86.0)
                            .font(egui::FontId::monospace(13.0)),
                    );
                    if !source_timecode_response.has_focus() {
                        self.source_timecode_text = format_duration(self.source_playhead);
                    } else if source_timecode_response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter))
                    {
                        match parse_timecode_input(
                            &self.source_timecode_text,
                            self.fps,
                            self.source_playhead,
                            asset.duration,
                        ) {
                            Some(target) => {
                                let was_playing = self.source_playing;
                                self.stop_source_playback();
                                self.source_playhead = target;
                                if was_playing {
                                    let asset = asset.clone();
                                    let span = self.source_out - target;
                                    self.play_source_media(asset, target, span.max(0.1));
                                } else if asset.has_video {
                                    self.request_frame(
                                        PreviewTarget::Source,
                                        asset.path.clone(),
                                        target,
                                        None,
                                    );
                                }
                            }
                            None => {
                                self.status = "Неверный формат времени источника.".into();
                            }
                        }
                    }
                    ui.label(format!("/ {}", format_duration(asset.duration)));
                    if ui
                        .small_button("In")
                        .on_hover_text("Установить начало выделения на текущем кадре")
                        .clicked()
                    {
                        self.source_in = self.source_playhead;
                    }
                    if ui
                        .small_button("Out")
                        .on_hover_text("Установить конец выделения на текущем кадре")
                        .clicked()
                    {
                        self.source_out = self
                            .source_playhead
                            .max(self.source_in + 0.05)
                            .min(asset.duration);
                    }
                    if ui
                        .small_button("Сброс In/Out")
                        .on_hover_text("Выбрать весь источник")
                        .clicked()
                    {
                        self.source_in = 0.0;
                        self.source_out = asset.duration;
                    }
                    if ui
                        .small_button("+ Вставить")
                        .on_hover_text("Вставить выбранный диапазон на таймлайн")
                        .clicked()
                    {
                        self.add_media_to_timeline(
                            asset.id,
                            if asset.has_video {
                                0
                            } else {
                                self.video_tracks
                            },
                            self.playhead,
                        );
                    }
                } else {
                    ui.label("Выберите файл в медиатеке для просмотра.");
                }
            } else {
                ui.separator();
                ui.label(
                    egui::RichText::new(format!(
                        "Курсор монтажа: {}",
                        format_timecode(self.playhead, self.fps)
                    ))
                    .color(Color32::from_gray(170)),
                );
            }
        });
        let active_video_clips: Vec<&Clip> = self
            .clips
            .iter()
            .filter(|clip| {
                clip.track < self.video_tracks
                    && self.playhead >= clip.start
                    && self.playhead < clip.end()
                    && media::video_track_visible(&self.tracks, clip.track, self.video_tracks)
            })
            .collect();
        let active_video_hidden = self.clips.iter().any(|clip| {
            clip.track < self.video_tracks
                && self.playhead >= clip.start
                && self.playhead < clip.end()
                && !media::video_track_visible(&self.tracks, clip.track, self.video_tracks)
        });
        let active_video_online = active_video_clips.iter().any(|clip| {
            self.media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .is_some_and(|asset| asset.has_video && asset.path.is_file())
        });
        let active_audio = self.clips.iter().any(|clip| {
            clip.track >= self.video_tracks
                && self.playhead >= clip.start
                && self.playhead < clip.end()
        });
        let timeline_has_video = self.clips.iter().any(|clip| clip.track < self.video_tracks);
        let timeline_hint = if active_video_online {
            "Загрузка кадра монтажа…"
        } else if !active_video_clips.is_empty()
            && active_video_clips
                .iter()
                .any(|clip| self.media.iter().all(|asset| asset.id != clip.media_id))
        {
            "Исходник клипа не найден в проекте — перепривяжите медиа"
        } else if !active_video_clips.is_empty()
            && active_video_clips.iter().any(|clip| {
                self.media
                    .iter()
                    .find(|asset| asset.id == clip.media_id)
                    .is_some_and(|asset| !asset.path.is_file())
            })
        {
            "Файл исходника недоступен — перепривяжите медиа или проверьте диск"
        } else if !active_video_clips.is_empty()
            && active_video_clips.iter().all(|clip| {
                self.media
                    .iter()
                    .find(|asset| asset.id == clip.media_id)
                    .is_some_and(|asset| !asset.has_video)
            })
        {
            "В активном клипе нет видеодорожки"
        } else if !active_video_clips.is_empty() {
            "Видеоклип выбран; ожидание кадра или ошибка декодирования"
        } else if active_video_hidden {
            "Видеоклип под курсором есть, но его дорожка скрыта или не в соло — включите глаз в заголовке дорожки"
        } else if active_audio {
            "На этой позиции есть аудио, но нет видеоклипа"
        } else if timeline_has_video {
            "Пустой участок (gap): на этой позиции нет видеоклипа"
        } else {
            "Добавьте видеоклип на таймлайн"
        };
        let source_hint: String = self
            .source_preview_error
            .as_deref()
            .unwrap_or_else(|| {
                if source_media
                    .as_ref()
                    .is_some_and(|asset| !asset.path.is_file())
                {
                    "Файл источника недоступен — перепривяжите медиа"
                } else if source_media.as_ref().is_some_and(|asset| !asset.has_video) {
                    "Выбран аудиофайл — у него нет видеокадра"
                } else if source_media.is_some() {
                    "Загрузка кадра источника…"
                } else {
                    "Выберите видео в медиатеке слева"
                }
            })
            .to_owned();
        let timeline_hint: String = self
            .timeline_preview_error
            .as_deref()
            .unwrap_or(timeline_hint)
            .to_owned();
        // Чёрный кадр в Program не должен маскироваться под норму:
        // - в gap устаревший чёрный кадр (например, после паузы посреди
        //   пустого участка) сбрасываем, чтобы показалась подсказка выше;
        // - при активных видеоклипах под курсором — предупреждающий оверлей.
        let program_frame_black = !self.playing
            && self
                .timeline_rgba
                .as_deref()
                .is_some_and(media::frame_is_effectively_black);
        if program_frame_black && !active_video_online {
            self.timeline_texture = None;
            self.timeline_rgba = None;
        }
        let fade_explains_black = {
            let effs =
                media::effective_transitions(&self.clips, &self.media, self.video_tracks);
            effs.iter().any(|e| {
                e.kind == media::TransitionKind::DipBlack
                    && self.playhead >= e.window().0
                    && self.playhead < e.window().1
                    && active_video_clips
                        .iter()
                        .any(|clip| clip.id == e.left_id || clip.id == e.right_id)
            })
        };
        let program_black_overlay: Option<(&str, u32)> = if program_frame_black
            && active_video_online
            && !fade_explains_black
        {
            Some(("Чёрный кадр при активных видеоклипах под курсором: проверьте позицию курсора и доступность исходников (ошибки FFmpeg — в статус-строке)", 12))
        } else {
            None
        };
        let source_total = source_media
            .as_ref()
            .map(|asset| asset.duration)
            .unwrap_or(0.0);
        let source_title = format!(
            "Источник · {} / {}",
            format_duration(self.source_playhead),
            format_duration(source_total)
        );
        let program_title = format!(
            "Монтаж · {} / {}",
            format_timecode(self.playhead, self.fps),
            format_timecode(self.timeline_duration(), self.fps)
        );
        // Транспорт монитора рисуется под видео — резервируем его высоту.
        let preview_height = (ui.available_height() - 52.0).max(120.0);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), preview_height),
            Layout::top_down(Align::Min),
            |ui| {
                let dual_view =
                    !self.editor_settings.single_viewer && ui.available_width() >= 760.0;
                if dual_view {
                    ui.columns(2, |columns| {
                        self.preview_panel(
                            &mut columns[0],
                            PreviewTarget::Source,
                            &source_title,
                            self.source_texture.clone(),
                            &source_hint,
                            None,
                            None,
                        );
                        self.preview_panel(
                            &mut columns[1],
                            PreviewTarget::Timeline,
                            &program_title,
                            self.timeline_texture.clone(),
                            &timeline_hint,
                            program_black_overlay,
                            None,
                        );
                    });
                } else {
                    match self.active_preview {
                        PreviewTarget::Source => self.preview_panel(
                            ui,
                            PreviewTarget::Source,
                            &source_title,
                            self.source_texture.clone(),
                            &source_hint,
                            None,
                            None,
                        ),
                        PreviewTarget::Timeline => self.preview_panel(
                            ui,
                            PreviewTarget::Timeline,
                            &program_title,
                            self.timeline_texture.clone(),
                            &timeline_hint,
                            program_black_overlay,
                            None,
                        ),
                    }
                }
            },
        );
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{} · {} {}",
                    self.project_name,
                    self.clips.len(),
                    clips_word(self.clips.len() as u64)
                ))
                .strong(),
            );
            ui.separator();
            let transport = |ui: &mut egui::Ui, label: &str, hint: &str, width: f32| {
                ui.add_sized([width, 34.0], egui::Button::new(label))
                    .on_hover_text(hint)
            };
            if transport(ui, icons::SKIP_BACK, "Перейти в начало", 42.0).clicked() {
                self.stop_playback();
                self.playhead = 0.0;
                self.timeline_offset = 0.0;
                self.project_dirty = true;
                self.seek_timeline();
            }
            if transport(ui, "−1 кадр", "На один кадр назад", 62.0).clicked() {
                self.stop_playback();
                self.playhead = (self.playhead - 1.0 / self.fps.max(1) as f64).max(0.0);
                self.project_dirty = true;
                self.seek_timeline();
            }
            let play_label = if self.playing {
                icons::PAUSE
            } else {
                icons::PLAY
            };
            if transport(
                ui,
                play_label,
                if self.playing {
                    "Пауза монтажа"
                } else {
                    "Воспроизвести монтаж"
                },
                42.0,
            )
            .clicked()
            {
                self.toggle_playback();
            }
            if transport(ui, "+1 кадр", "На один кадр вперёд", 62.0).clicked() {
                self.stop_playback();
                self.playhead += 1.0 / self.fps.max(1) as f64;
                self.project_dirty = true;
                self.seek_timeline();
            }
            if transport(ui, icons::SKIP_FORWARD, "Перейти в конец таймлайна", 42.0).clicked()
            {
                self.stop_playback();
                self.playhead = self.timeline_duration();
                self.project_dirty = true;
                self.seek_timeline();
            }
            let loop_button = ui
                .add_sized(
                    [42.0, 34.0],
                    egui::Button::new(icons::REPEAT).fill(if self.loop_playback {
                        theme::ACCENT
                    } else {
                        Color32::TRANSPARENT
                    }),
                )
                .on_hover_text("Зацикленное воспроизведение монтажа");
            if loop_button.clicked() {
                self.loop_playback = !self.loop_playback;
            }
            let timecode_response = ui.add(
                egui::TextEdit::singleline(&mut self.viewer_timecode_text)
                    .desired_width(112.0)
                    .font(egui::FontId::monospace(13.0)),
            );
            if !timecode_response.has_focus() {
                self.viewer_timecode_text = format_timecode(self.playhead, self.fps);
            } else if timecode_response.lost_focus()
                && ui.input(|input| input.key_pressed(egui::Key::Enter))
            {
                match parse_timecode_input(
                    &self.viewer_timecode_text,
                    self.fps,
                    self.playhead,
                    self.timeline_duration(),
                ) {
                    Some(target) => {
                        self.stop_playback();
                        self.playhead = target;
                        self.project_dirty = true;
                        self.seek_timeline();
                    }
                    None => {
                        self.status = "Время: HH:MM:SS:FF, кадры числом или +N/-N кадров.".into();
                    }
                }
            }
            ui.label(
                egui::RichText::new(format!(
                    "/ {}",
                    format_timecode(self.timeline_duration(), self.fps)
                ))
                .monospace()
                .strong(),
            )
            .on_hover_text("Длительность монтажа");
        });
    }

    fn preview_panel(
        &mut self,
        ui: &mut egui::Ui,
        target: PreviewTarget,
        title: &str,
        texture: Option<egui::TextureHandle>,
        hint: &str,
        overlay: Option<(&str, u32)>,
        transform: Option<(f32, f32, f32, f32)>,
    ) {
        let slot = match target {
            PreviewTarget::Source => 0,
            PreviewTarget::Timeline => 1,
        };
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(title)
                    .size(10.0)
                    .strong()
                    .color(Color32::from_gray(165)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .selectable_label(self.editor_settings.show_safe_zones, "Зоны")
                    .on_hover_text("Безопасные зоны кадра: действие 95% / текст 90% и центр")
                    .clicked()
                {
                    self.editor_settings.show_safe_zones = !self.editor_settings.show_safe_zones;
                    self.editor_settings_dirty = true;
                }
                if self.viewer_zoom[slot] > 1.0 {
                    let reset = ui
                        .small_button("100%")
                        .on_hover_text("Сбросить масштаб вьювера");
                    if reset.clicked() {
                        self.viewer_zoom[slot] = 1.0;
                        self.viewer_pan[slot] = Vec2::ZERO;
                    }
                }
            });
        });
        let height = (ui.available_height() - 20.0).max(100.0);
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), height),
            Sense::click_and_drag(),
        );
        let pixels_per_point = ui.ctx().pixels_per_point().max(0.1);
        let monitor_px = (
            (rect.width() * pixels_per_point) as u32,
            (rect.height() * pixels_per_point) as u32,
        );
        match target {
            PreviewTarget::Source => self.source_monitor_px = monitor_px,
            PreviewTarget::Timeline => self.timeline_monitor_px = monitor_px,
        }
        ui.painter()
            .rect_filled(rect, 2.0, Color32::from_rgb(13, 15, 18));
        let mut zoom = self.viewer_zoom[slot];
        let mut pan = self.viewer_pan[slot];
        if response.double_clicked() {
            zoom = 1.0;
            pan = Vec2::ZERO;
        }
        if response.hovered() && ui.ctx().input(|input| input.modifiers.ctrl) {
            let scroll = ui.ctx().input(|input| {
                input
                    .raw
                    .events
                    .iter()
                    .fold(0.0f32, |acc, event| match event {
                        egui::Event::MouseWheel { delta, .. } => acc + delta.y,
                        _ => acc,
                    })
            });
            if scroll != 0.0 {
                if let Some(cursor) = response.hover_pos() {
                    let factor = (scroll * 0.002).exp();
                    let (next_zoom, next_pan) = zoom_at_cursor(rect, zoom, pan, cursor, factor);
                    zoom = next_zoom;
                    pan = next_pan;
                }
            }
        }
        if response.dragged_by(egui::PointerButton::Middle) {
            pan += response.drag_delta();
        }
        if zoom <= 1.0 {
            pan = Vec2::ZERO;
        } else {
            pan.x = pan.x.clamp(-rect.width(), rect.width());
            pan.y = pan.y.clamp(-rect.height(), rect.height());
        }
        self.viewer_zoom[slot] = zoom;
        self.viewer_pan[slot] = pan;
        if let Some(texture) = texture {
            let frame_aspect = match target {
                PreviewTarget::Source => self.source_frame_px,
                PreviewTarget::Timeline => self.timeline_frame_px,
            };
            let image_rect = viewer_image_rect(
                rect,
                zoom,
                pan,
                frame_aspect.0.max(1) as f32 / frame_aspect.1.max(1) as f32,
            );
            let painter = ui.painter().with_clip_rect(rect);
            let (scale, offset_x, offset_y, rotation) = transform.unwrap_or((1.0, 0.0, 0.0, 0.0));
            let center = image_rect.center()
                + Vec2::new(
                    offset_x * image_rect.width() / 100.0,
                    offset_y * image_rect.height() / 100.0,
                );
            let half = image_rect.size() * (scale.clamp(0.1, 3.0) * 0.5);
            let angle = rotation.to_radians();
            let (sin, cos) = angle.sin_cos();
            let rotate = |point: Vec2| {
                center + Vec2::new(point.x * cos - point.y * sin, point.x * sin + point.y * cos)
            };
            let corners = [
                rotate(Vec2::new(-half.x, -half.y)),
                rotate(Vec2::new(half.x, -half.y)),
                rotate(Vec2::new(half.x, half.y)),
                rotate(Vec2::new(-half.x, half.y)),
            ];
            let mut mesh = egui::Mesh::with_texture(texture.id());
            for (pos, uv) in corners.into_iter().zip([
                Pos2::new(0.0, 0.0),
                Pos2::new(1.0, 0.0),
                Pos2::new(1.0, 1.0),
                Pos2::new(0.0, 1.0),
            ]) {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos,
                    uv,
                    color: Color32::WHITE,
                });
            }
            mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
            painter.add(egui::Shape::mesh(mesh));
            if self.editor_settings.show_safe_zones {
                draw_safe_zones(&painter, image_rect);
            }
            if let Some((text, size)) = overlay.filter(|(text, _)| !text.trim().is_empty()) {
                let font = FontId::proportional(size as f32);
                let galley = painter.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE);
                let center = Pos2::new(image_rect.center().x, image_rect.bottom() - 32.0);
                let box_rect =
                    Rect::from_center_size(center, galley.size() + Vec2::new(24.0, 12.0));
                painter.rect_filled(box_rect, 4.0, Color32::from_black_alpha(170));
                painter.text(center, Align2::CENTER_CENTER, text, font, Color32::WHITE);
            }
        } else {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(13.0),
                Color32::from_gray(135),
            );
        }
    }
}
