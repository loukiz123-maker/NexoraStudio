//! Таймлайн редактора: линейки, дорожки по типам (видео/аудио разной
//! высоты), инструменты правки и перетаскивание. Методы — на `KadrixApp`.

use crate::media::PreviewTarget;
use crate::*;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;
use std::sync::atomic::Ordering;

impl KadrixApp {
    pub(crate) fn draw_timeline_panel_ui(&mut self, ui: &mut egui::Ui) {
        let height = ui.available_height();
        self.timeline_panel(ui, height);
    }

    fn timeline_panel(&mut self, ui: &mut egui::Ui, height: f32) {
        let lang = self.lang();
        ui.spacing_mut().button_padding = Vec2::new(9.0, 5.0);
        let has_selected_clip = self
            .selected_clip
            .and_then(|id| self.clips.iter().find(|clip| clip.id == id))
            .is_some();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(self.t("tl.title")).size(14.0).strong());
            ui.separator();
            let add_video = ui
                .add_enabled(self.video_tracks < 3, egui::Button::new("+ V"))
                .on_hover_text(if self.video_tracks < 3 {
                    self.t("tl.add_video_track")
                } else {
                    self.t("tl.video_tracks_full")
                });
            if add_video.clicked() {
                self.add_video_track();
            }
            let add_audio = ui
                .add_enabled(self.audio_tracks < 3, egui::Button::new("+ A"))
                .on_hover_text(if self.audio_tracks < 3 {
                    self.t("tl.add_audio_track")
                } else {
                    self.t("tl.audio_tracks_full")
                });
            if add_audio.clicked() {
                self.add_audio_track();
            }
            ui.separator();
            let zoom_out = ui
                .add_enabled(self.zoom > 0.251, egui::Button::new("−"))
                .on_hover_text(self.t("tl.zoom_out_hover"));
            if zoom_out.clicked() {
                self.zoom = (self.zoom / 1.2).max(TIMELINE_ZOOM_MIN);
            }
            ui.label(format!("{:.0}%", self.zoom * 100.0))
                .on_hover_text(self.t("tl.zoom_hover"));
            let zoom_in = ui
                .add_enabled(self.zoom < 19.999, egui::Button::new("+"))
                .on_hover_text(self.t("tl.zoom_in_hover"));
            if zoom_in.clicked() {
                self.zoom = (self.zoom * 1.2).min(TIMELINE_ZOOM_MAX);
            }
            let scroll_left = ui
                .add_enabled(
                    self.timeline_offset > 0.0,
                    egui::Button::new(format!(
                        "{}10{}",
                        icons::ARROW_LEFT,
                        self.t("tl.seconds_short")
                    )),
                )
                .on_hover_text(self.t("tl.scroll_left_hover"));
            if scroll_left.clicked() {
                self.timeline_offset = (self.timeline_offset - 10.0).max(0.0);
            }
            if ui
                .small_button(format!(
                    "10{}{}",
                    self.t("tl.seconds_short"),
                    icons::ARROW_RIGHT
                ))
                .on_hover_text(self.t("tl.scroll_right_hover"))
                .clicked()
            {
                self.timeline_offset += 10.0;
            }
            ui.separator();
            let (video_h, audio_h) = (
                self.editor_settings.video_track_height,
                self.editor_settings.audio_track_height,
            );
            let track_height_label = match (video_h, audio_h) {
                (72.0, 56.0) => self.t("tl.height_standard"),
                (52.0, 40.0) => self.t("tl.height_compact"),
                (92.0, 68.0) => self.t("tl.height_large"),
                _ => self.t("tl.height_custom"),
            };
            ui.menu_button(
                format!("{} {track_height_label}", self.t("tl.heights_label")),
                |ui| {
                    for (label, vh, ah) in [
                        (self.t("tl.height_standard_px"), 72.0, 56.0),
                        (self.t("tl.height_compact_px"), 52.0, 40.0),
                        (self.t("tl.height_large_px"), 92.0, 68.0),
                    ] {
                        if ui
                            .selectable_label(video_h == vh && audio_h == ah, label)
                            .clicked()
                        {
                            self.editor_settings.video_track_height = vh;
                            self.editor_settings.audio_track_height = ah;
                            self.mark_editor_settings_changed();
                            ui.close_menu();
                        }
                    }
                },
            )
            .response
            .on_hover_text(self.t("tl.heights_hover"));
        });
        ui.horizontal(|ui| {
            ui.label(self.t("tl.edit_label"));
            ui.label(self.t("tl.place_label"))
                .on_hover_text(self.t("tl.place_hover"));
            for mode in [EditMode::Overwrite, EditMode::Insert] {
                if ui
                    .selectable_label(self.edit_mode == mode, mode.label())
                    .on_hover_text(match mode {
                        EditMode::Overwrite => self.t("tl.mode_overwrite_hover"),
                        EditMode::Insert => self.t("tl.mode_insert_hover"),
                    })
                    .clicked()
                {
                    self.edit_mode = mode;
                }
            }
            ui.separator();
            ui.label(self.t("tl.tool_label"));
            for tool in [
                TrimTool::Selection,
                TrimTool::Roll,
                TrimTool::Slip,
                TrimTool::Slide,
                TrimTool::Hand,
                TrimTool::Zoom,
            ] {
                if ui
                    .selectable_label(self.trim_tool == tool, tool.label_for(lang))
                    .on_hover_text(match tool {
                        TrimTool::Selection => self.t("tl.tool_selection_hover"),
                        TrimTool::Roll => self.t("tl.tool_roll_hover"),
                        TrimTool::Slip => self.t("tl.tool_slip_hover"),
                        TrimTool::Slide => self.t("tl.tool_slide_hover"),
                        TrimTool::Hand => self.t("tl.tool_hand_hover"),
                        TrimTool::Zoom => self.t("tl.tool_zoom_hover"),
                    })
                    .clicked()
                {
                    self.trim_tool = tool;
                }
            }
            if matches!(
                self.trim_tool,
                TrimTool::Roll | TrimTool::Slip | TrimTool::Slide
            ) {
                let kind = self.trim_tool;
                if ui
                    .button(self.t("tl.one_frame_back"))
                    .on_hover_text(format!(
                        "{} {} {}",
                        self.t("tl.apply_tool"),
                        kind.label_for(lang),
                        self.t("tl.trim_back_suffix")
                    ))
                    .clicked()
                {
                    self.apply_trim_delta(kind, -1);
                }
                if ui
                    .button(self.t("tl.one_frame_fwd"))
                    .on_hover_text(format!(
                        "{} {} {}",
                        self.t("tl.apply_tool"),
                        kind.label_for(lang),
                        self.t("tl.trim_fwd_suffix")
                    ))
                    .clicked()
                {
                    self.apply_trim_delta(kind, 1);
                }
            }
            let split = ui
                .add_enabled(
                    has_selected_clip,
                    egui::Button::new(format!("{} {}", icons::SCISSORS, self.t("tl.split_button"))),
                )
                .on_hover_text(self.t("tl.split_hover"));
            if split.clicked() {
                self.split_selected();
            }
            let ripple = ui
                .add_enabled(
                    has_selected_clip,
                    egui::Button::new(format!(
                        "{} {}",
                        icons::ARROW_FAT_DOWN,
                        self.t("tl.ripple_button")
                    )),
                )
                .on_hover_text(self.t("tl.ripple_hover"));
            if ripple.clicked() {
                self.ripple_delete_selected();
            }
            let delete = ui
                .add_enabled(
                    has_selected_clip,
                    egui::Button::new(format!("{} {}", icons::TRASH, self.t("tl.delete"))),
                )
                .on_hover_text(self.t("tl.delete_hover"));
            if delete.clicked() {
                self.delete_selected();
            }
            if ui
                .button(self.t("tl.add_marker"))
                .on_hover_text(self.t("tl.add_marker_hover"))
                .clicked()
            {
                self.add_marker();
            }
            let snap = ui
                .selectable_label(
                    self.snapping,
                    format!("{} {}", icons::MAGNET, self.t("tl.snap_button")),
                )
                .on_hover_text(self.t("tl.snap_hover"));
            if snap.clicked() {
                self.snapping = !self.snapping;
            }
        });
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), (height - 54.0).max(120.0)),
            Sense::click_and_drag(),
        );
        self.timeline_rect = Some(rect);
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 3.0, Color32::from_rgb(22, 25, 29));
        let label_width = TIMELINE_LABEL_WIDTH;
        let ruler_h = TIMELINE_RULER_HEIGHT;
        let track_count = self.video_tracks + self.audio_tracks;
        let (video_lane_h, audio_lane_h) = timeline_lane_heights(
            rect.height(),
            ruler_h,
            self.video_tracks,
            self.audio_tracks,
            self.editor_settings.video_track_height,
            self.editor_settings.audio_track_height,
        );
        let lane_tops = timeline_lane_tops(
            ruler_h,
            self.video_tracks,
            self.audio_tracks,
            video_lane_h,
            audio_lane_h,
        );
        let video_track_count = self.video_tracks;
        let lane_h_at = |track: usize| {
            if track < video_track_count {
                video_lane_h
            } else {
                audio_lane_h
            }
        };
        let left = rect.left() + label_width;
        let mut pps = 9.0 * self.zoom;
        let ruler_rect = Rect::from_min_max(
            Pos2::new(left, rect.top()),
            Pos2::new(rect.right(), rect.top() + ruler_h),
        );
        let ruler_response = ui.interact(
            ruler_rect,
            ui.id().with("timeline-ruler"),
            Sense::click_and_drag(),
        );
        let scroll = ui.ctx().input(|input| {
            let pointer = input.pointer.hover_pos();
            if pointer.is_some_and(|point| rect.contains(point)) {
                Some((
                    input.smooth_scroll_delta,
                    input.modifiers.shift,
                    input.modifiers.ctrl || input.modifiers.command,
                    pointer.unwrap(),
                ))
            } else {
                None
            }
        });
        if let Some((delta, shift, zoom_modifier, pointer)) = scroll {
            let scroll_x = if delta.x.abs() > 0.1 {
                delta.x
            } else if shift || !zoom_modifier {
                delta.y
            } else {
                0.0
            };
            if zoom_modifier && delta.y.abs() > 0.1 {
                let anchor_time = timeline_time_at_x(pointer.x, left, self.timeline_offset, pps);
                self.zoom = (self.zoom * if delta.y > 0.0 { 1.08 } else { 1.0 / 1.08 })
                    .clamp(TIMELINE_ZOOM_MIN, TIMELINE_ZOOM_MAX);
                pps = 9.0 * self.zoom;
                self.timeline_offset =
                    (anchor_time - timeline_time_at_x(pointer.x, left, 0.0, pps)).max(0.0);
            } else if scroll_x.abs() > 0.1 {
                self.timeline_offset =
                    (self.timeline_offset - scroll_x as f64 / pps as f64).max(0.0);
            }
        }
        if ruler_response.drag_started() {
            // Воспроизведение не глушим: scrub берёт позицию, на
            // отпускании движок перезапускается от новой точки.
            self.timeline_scrubbing = true;
        }
        let ruler_seek_pointer = ui.ctx().input(|input| input.pointer.interact_pos());
        if ruler_response.clicked()
            || ruler_response.dragged()
            || (self.timeline_scrubbing
                && ruler_response.hovered()
                && ui.ctx().input(|input| input.pointer.primary_down()))
        {
            if let Some(pointer) = ruler_seek_pointer {
                self.playhead = timeline_time_at_x(
                    pointer.x.clamp(left, rect.right()),
                    left,
                    self.timeline_offset,
                    pps,
                );
                self.project_dirty = true;
                self.seek_timeline();
            }
        }
        if ruler_response.drag_stopped() || ui.ctx().input(|input| input.pointer.any_released()) {
            self.timeline_scrubbing = false;
            if self.playing {
                self.seek_timeline();
            }
        }
        let major_step = [
            0.2_f64, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0,
        ]
        .into_iter()
        .find(|step| *step * pps as f64 >= 76.0)
        .unwrap_or(600.0);
        let minor_step = major_step / 5.0;
        let ruler_visible_end = self.timeline_offset + (rect.right() - left) as f64 / pps as f64;
        let first_tick = (self.timeline_offset / minor_step).floor() as i64;
        let last_tick = (ruler_visible_end / minor_step).ceil() as i64;
        for tick in first_tick..=last_tick {
            let time = tick as f64 * minor_step;
            let x = left + ((time - self.timeline_offset) as f32 * pps);
            if x < left || x > rect.right() {
                continue;
            }
            let major = tick.rem_euclid(5) == 0;
            let tick_height = if major { 8.0 } else { 4.0 };
            painter.line_segment(
                [
                    Pos2::new(x, rect.top() + ruler_h - tick_height),
                    Pos2::new(x, rect.top() + ruler_h),
                ],
                Stroke::new(
                    1.0_f32,
                    if major {
                        Color32::from_gray(150)
                    } else {
                        Color32::from_gray(95)
                    },
                ),
            );
            if major {
                let label = if major_step < 1.0 {
                    format!("{time:.1}s")
                } else if time < 60.0 {
                    format!("{time:.0}s")
                } else {
                    format!("{:02}:{:02}", (time / 60.0) as u64, time as u64 % 60)
                };
                painter.text(
                    Pos2::new(x + 4.0, rect.top() + 10.0),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(9.0),
                    Color32::from_gray(175),
                );
            }
        }
        painter.rect_filled(
            Rect::from_min_max(rect.min, Pos2::new(left, rect.top() + ruler_h)),
            0.0,
            theme::BG_PANEL,
        );
        painter.text(
            Pos2::new(rect.left() + 10.0, rect.top() + 10.0),
            Align2::LEFT_CENTER,
            self.t("tl.time_label"),
            FontId::proportional(9.0),
            Color32::from_gray(145),
        );
        painter.line_segment(
            [Pos2::new(left, rect.top()), Pos2::new(left, rect.bottom())],
            Stroke::new(1.0_f32, Color32::from_gray(62)),
        );
        let mut track_action: Option<(usize, u8)> = None;
        for track in 0..track_count {
            let lane_h = lane_h_at(track);
            let y = rect.top() + lane_tops[track];
            let lane =
                Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), lane_h));
            let header =
                Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(label_width, lane_h));
            let is_video = track < self.video_tracks;
            let lane_fill = if track % 2 == 0 {
                theme::BG_PANEL
            } else {
                theme::BG_APP
            };
            let accent = if is_video {
                theme::CLIP_VIDEO
            } else {
                theme::CLIP_AUDIO
            };
            painter.rect_filled(lane, 0.0, lane_fill);
            painter.rect_filled(header, 0.0, theme::BG_RAISED);
            let control = media::control_for(&self.tracks, track);
            if control.locked {
                painter.rect_filled(
                    header,
                    0.0,
                    Color32::from_rgba_unmultiplied(140, 70, 35, 80),
                );
            }
            if if is_video {
                control.hidden
            } else {
                control.muted
            } {
                painter.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(left, y),
                        Vec2::new((rect.right() - left).max(0.0), lane_h),
                    ),
                    0.0,
                    Color32::from_black_alpha(85),
                );
            }
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.left() + 8.0, y + 10.0),
                    Vec2::new(3.0, (lane_h - 20.0).max(6.0)),
                ),
                2.0,
                accent,
            );
            let label = if is_video {
                format!("V{}", track + 1)
            } else {
                format!("A{}", track - self.video_tracks + 1)
            };
            let kind = if is_video {
                self.t("tl.kind_video")
            } else {
                self.t("tl.kind_audio")
            };
            painter.text(
                Pos2::new(rect.left() + 18.0, y + 13.0),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(13.0),
                Color32::WHITE,
            );
            painter.text(
                Pos2::new(rect.left() + 44.0, y + 13.0),
                Align2::LEFT_CENTER,
                kind,
                FontId::proportional(10.0),
                Color32::from_gray(143),
            );
            let button_y = y + lane_h - 32.0;
            let bx = rect.left() + 16.0;
            let track_button = |ui: &mut egui::Ui,
                                x: f32,
                                label: &str,
                                active: bool,
                                active_fill: Color32,
                                hint: String| {
                ui.put(
                    Rect::from_min_size(Pos2::new(x, button_y), Vec2::new(28.0, 28.0)),
                    egui::Button::new(egui::RichText::new(label).size(12.0)).fill(if active {
                        active_fill
                    } else {
                        theme::CONTROL_RAIL
                    }),
                )
                .on_hover_text(hint)
                .clicked()
            };
            if track_button(
                ui,
                bx,
                if control.locked {
                    icons::LOCK
                } else {
                    icons::LOCK_OPEN
                },
                control.locked,
                Color32::from_rgb(170, 100, 40),
                format!(
                    "{}: {}",
                    track_label(track, self.video_tracks),
                    self.t("tl.lock_hover_suffix")
                ),
            ) {
                track_action = Some((track, 0));
            }
            if track_button(
                ui,
                bx + 30.0,
                if control.muted {
                    icons::SPEAKER_X
                } else {
                    icons::SPEAKER_HIGH
                },
                control.muted,
                Color32::from_rgb(170, 60, 50),
                format!(
                    "{}: {}",
                    track_label(track, self.video_tracks),
                    self.t("tl.mute_hover_suffix")
                ),
            ) {
                track_action = Some((track, 1));
            }
            if track_button(
                ui,
                bx + 60.0,
                "S",
                control.solo,
                Color32::from_rgb(170, 60, 50),
                format!(
                    "{}: {}",
                    track_label(track, self.video_tracks),
                    self.t("tl.solo_hover_suffix")
                ),
            ) {
                track_action = Some((track, 2));
            }
            if is_video {
                if track_button(
                    ui,
                    bx + 90.0,
                    if control.hidden {
                        icons::EYE_SLASH
                    } else {
                        icons::EYE
                    },
                    control.hidden,
                    Color32::from_rgb(170, 60, 50),
                    format!(
                        "{}: {}",
                        track_label(track, self.video_tracks),
                        self.t("tl.hidden_hover_suffix")
                    ),
                ) {
                    track_action = Some((track, 3));
                }
            }
            painter.line_segment(
                [
                    Pos2::new(rect.left(), y + lane_h),
                    Pos2::new(rect.right(), y + lane_h),
                ],
                Stroke::new(1.0_f32, Color32::from_gray(45)),
            );
            painter.line_segment(
                [Pos2::new(left, y), Pos2::new(left, y + lane_h)],
                Stroke::new(1.0_f32, Color32::from_gray(57)),
            );
        }
        if let Some((track, action)) = track_action {
            self.tracks = media::normalize_track_controls(
                std::mem::take(&mut self.tracks),
                self.video_tracks + self.audio_tracks,
            );
            if track < self.tracks.len() {
                self.remember_edit();
                let (name, enabled) = match action {
                    0 => {
                        self.tracks[track].locked = !self.tracks[track].locked;
                        (self.t("tl.toggle_lock"), self.tracks[track].locked)
                    }
                    1 => {
                        self.tracks[track].muted = !self.tracks[track].muted;
                        (self.t("tl.toggle_mute"), self.tracks[track].muted)
                    }
                    2 => {
                        self.tracks[track].solo = !self.tracks[track].solo;
                        (self.t("tl.toggle_solo"), self.tracks[track].solo)
                    }
                    _ => {
                        self.tracks[track].hidden = !self.tracks[track].hidden;
                        (self.t("tl.toggle_hidden"), self.tracks[track].hidden)
                    }
                };
                self.status = format!(
                    "{} {}: {} — {}.",
                    self.t("tl.track_status_label"),
                    track_label(track, self.video_tracks),
                    name,
                    if enabled {
                        self.t("tl.enabled")
                    } else {
                        self.t("tl.disabled")
                    }
                );
            }
            self.seek_timeline();
        }
        for tick in first_tick..=last_tick {
            let time = tick as f64 * minor_step;
            let x = left + ((time - self.timeline_offset) as f32 * pps);
            if x < left || x > rect.right() {
                continue;
            }
            let major = tick.rem_euclid(5) == 0;
            painter.line_segment(
                [
                    Pos2::new(x, rect.top() + ruler_h),
                    Pos2::new(x, rect.bottom()),
                ],
                Stroke::new(
                    if major { 0.8_f32 } else { 0.5_f32 },
                    if major {
                        Color32::from_gray(52)
                    } else {
                        Color32::from_gray(37)
                    },
                ),
            );
        }
        let external_file_hovered = ui.ctx().input(|input| !input.raw.hovered_files.is_empty());
        let drag_pointer = ui.ctx().input(|input| input.pointer.hover_pos());
        if self.media_drag.is_some() || self.pending_drag_path.is_some() {
            if let Some(pointer) = drag_pointer.filter(|point| {
                rect.contains(*point)
                    && point.y >= rect.top() + ruler_h
                    && point.x >= left
                    && !lane_tops.is_empty()
            }) {
                let target_track = timeline_track_at_offset(pointer.y - rect.top(), &lane_tops)
                    .min(track_count.saturating_sub(1));
                let target_lane = Rect::from_min_size(
                    Pos2::new(rect.left(), rect.top() + lane_tops[target_track]),
                    Vec2::new(rect.width(), lane_h_at(target_track)),
                );
                painter.rect_filled(
                    target_lane,
                    0.0,
                    Color32::from_rgba_unmultiplied(50, 190, 130, 35),
                );
                let x = pointer.x;
                painter.line_segment(
                    [
                        Pos2::new(x, rect.top() + ruler_h),
                        Pos2::new(x, rect.bottom()),
                    ],
                    Stroke::new(2.0_f32, Color32::from_rgb(74, 240, 153)),
                );
            }
        }
        if self.media_drag.is_some() || self.pending_drag_path.is_some() || external_file_hovered {
            painter.rect_stroke(
                rect.shrink(1.0),
                4.0,
                Stroke::new(2.0_f32, Color32::from_rgb(76, 198, 226)),
                egui::StrokeKind::Inside,
            );
            let hint = if self.media_drag.is_some() || self.pending_drag_path.is_some() {
                self.t("tl.drop_clip_hint")
            } else {
                self.t("tl.drop_files_hint")
            };
            painter.text(
                Pos2::new(rect.center().x, rect.top() + ruler_h + 12.0),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(11.0),
                Color32::from_rgb(115, 219, 242),
            );
        }
        if self.pending_drag_path.is_some() && self.media_drag.is_none() {
            let released_at = ui.ctx().input(|input| {
                input
                    .pointer
                    .any_released()
                    .then(|| input.pointer.interact_pos())
                    .flatten()
            });
            if let Some(pointer) = released_at {
                if rect.contains(pointer) && pointer.x >= left && pointer.y >= rect.top() + ruler_h
                {
                    let track = timeline_track_at_offset(pointer.y - rect.top(), &lane_tops)
                        .min(track_count.saturating_sub(1));
                    let start = (self.timeline_offset + ((pointer.x - left) / pps).max(0.0) as f64)
                        .max(0.0);
                    if let Some(path) = self.pending_drag_path.take() {
                        self.pending_drop_positions.insert(path, (track, start));
                    }
                } else {
                    self.pending_drag_path = None;
                }
            }
        }
        if let Some(media_id) = self.media_drag {
            let released_at = ui.ctx().input(|input| {
                input
                    .pointer
                    .any_released()
                    .then(|| input.pointer.interact_pos())
                    .flatten()
            });
            if let Some(pointer) = released_at {
                let bin_index = self
                    .bin_row_rects
                    .iter()
                    .find(|(_, row)| row.contains(pointer))
                    .map(|(index, _)| *index);
                if let Some(index) = bin_index {
                    let name = self
                        .bins
                        .get(index)
                        .map(|bin| bin.name.clone())
                        .unwrap_or_default();
                    if self
                        .bins
                        .get(index)
                        .is_some_and(|bin| bin.media_ids.contains(&media_id))
                    {
                        self.status = format!(
                            "{} {}{}{}.",
                            self.t("tl.bin_already_label"),
                            i18n::tr(lang, "media.quote_open"),
                            name,
                            self.t("tl.quote_close")
                        );
                    } else {
                        self.remember_edit();
                        add_media_to_bin(&mut self.bins, index, media_id);
                        self.project_dirty = true;
                        self.status = format!(
                            "{} {}{}{}.",
                            self.t("tl.bin_added_label"),
                            i18n::tr(lang, "media.quote_open"),
                            name,
                            self.t("tl.quote_close")
                        );
                    }
                } else if rect.contains(pointer)
                    && pointer.x >= left
                    && pointer.y >= rect.top() + ruler_h
                {
                    if let Some(asset) = self
                        .media
                        .iter()
                        .find(|asset| asset.id == media_id)
                        .cloned()
                    {
                        let requested_track =
                            timeline_track_at_offset(pointer.y - rect.top(), &lane_tops)
                                .min(track_count.saturating_sub(1));
                        let track = if asset.has_video {
                            requested_track.min(self.video_tracks.saturating_sub(1))
                        } else {
                            self.video_tracks
                                + requested_track
                                    .saturating_sub(self.video_tracks)
                                    .min(self.audio_tracks.saturating_sub(1))
                        };
                        let mut start = (self.timeline_offset
                            + ((pointer.x - left) / pps).max(0.0) as f64)
                            .max(0.0);
                        if self.snapping {
                            let target = self
                                .clips
                                .iter()
                                .flat_map(|clip| [clip.start, clip.end()])
                                .min_by(|a, b| (a - start).abs().total_cmp(&(b - start).abs()));
                            if let Some(target) = target {
                                if (target - start).abs() < 0.12 {
                                    start = target;
                                }
                            }
                        }
                        self.selected_media = Some(asset.id);
                        let relative_track = if asset.has_video {
                            requested_track
                        } else {
                            track - self.video_tracks
                        };
                        self.add_media_to_timeline(asset.id, relative_track, start);
                    }
                }
                self.media_drag = None;
                self.pending_drag_path = None;
            }
        }
        let mut hit_rects: Vec<(u64, Rect, egui::Response)> = Vec::new();
        let mut clip_action: Option<(u64, u8)> = None;
        self.timeline_view_width = (rect.right() - left).max(0.0);
        let visible_end = self.timeline_offset + (rect.right() - left).max(0.0) as f64 / pps as f64;
        let clips_snapshot: Vec<Clip> = self
            .clips
            .iter()
            .filter(|clip| {
                clip.end() >= self.timeline_offset
                    && clip.start <= visible_end
                    && clip.track < track_count
            })
            .cloned()
            .collect();
        let mut timeline_thumbnail_requests = Vec::new();
        for clip in &clips_snapshot {
            let track = clip.track.min(track_count.saturating_sub(1));
            let lane_h = lane_h_at(track);
            let lane_top = lane_tops.get(track).copied().unwrap_or(ruler_h);
            let y = rect.top() + lane_top + 4.0;
            let x = left + (clip.start - self.timeline_offset) as f32 * pps;
            let width = (clip.duration as f32 * pps).max(16.0);
            let clip_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, lane_h - 8.0));
            if !clip_rect.intersects(rect) {
                continue;
            }
            // Весь клип рисуется только внутри области дорожек: заголовки
            // слева и линейка сверху клипами не перекрываются никогда.
            let tracks_rect = Rect::from_min_max(Pos2::new(left, rect.top() + ruler_h), rect.max);
            let painter = painter.with_clip_rect(clip_rect.intersect(tracks_rect));
            let selected = self.selected_clip == Some(clip.id);
            let asset_name = self
                .media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .map(Media::name)
                .unwrap_or_else(|| self.t("tl.source_missing").into());
            let tint = if track < self.video_tracks {
                theme::CLIP_VIDEO
            } else {
                theme::CLIP_AUDIO
            };
            let tint = if self.track_locked(track) {
                tint.gamma_multiply(0.55)
            } else {
                tint
            };
            painter.rect_filled(clip_rect, 3.0, tint);
            if track < self.video_tracks {
                if let Some(asset) = self.media.iter().find(|asset| asset.id == clip.media_id) {
                    if let Some(frames) = self.media_thumbnails.get(&asset.id) {
                        let visible_clip = clip_rect.intersect(rect);
                        let image_painter = painter.with_clip_rect(visible_clip);
                        let tile_width = (clip_rect.height() * 16.0 / 9.0).max(28.0);
                        let first_tile_x = clip_rect.left()
                            + ((visible_clip.left() - clip_rect.left()) / tile_width).floor()
                                * tile_width;
                        let mut tile_x = first_tile_x;
                        while tile_x < visible_clip.right() {
                            let tile = Rect::from_min_size(
                                Pos2::new(tile_x, clip_rect.top()),
                                Vec2::new(tile_width, clip_rect.height()),
                            );
                            let clip_offset =
                                ((tile.center().x - clip_rect.left()) / pps).max(0.0) as f64;
                            let source_at = clip.source_in + clip_offset * clip.speed;
                            let frame_index =
                                timeline_thumbnail_index(source_at, asset.duration, frames.len());
                            let bucket = timeline_thumbnail_bucket(source_at, asset.duration);
                            let key = (asset.id, bucket);
                            if let Some(texture) = self.timeline_thumbnails.get(&key) {
                                image_painter.image(
                                    texture.id(),
                                    tile,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::from_white_alpha(220),
                                );
                            } else {
                                if let Some(texture) = frames.get(frame_index) {
                                    image_painter.image(
                                        texture.id(),
                                        tile,
                                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                        Color32::from_white_alpha(190),
                                    );
                                }
                                if !self.pending_timeline_thumbnail_keys.contains(&key)
                                    && !self.failed_timeline_thumbnail_keys.contains(&key)
                                {
                                    timeline_thumbnail_requests.push((
                                        asset.id,
                                        asset.path.clone(),
                                        asset.duration,
                                        source_at,
                                    ));
                                }
                            }
                            tile_x += tile_width;
                        }
                        painter.rect_filled(clip_rect, 3.0, Color32::from_black_alpha(75));
                    }
                }
            } else if let Some(texture) = self
                .media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .and_then(|asset| self.media_waveforms.get(&asset.id))
            {
                let media_duration = self
                    .media
                    .iter()
                    .find(|asset| asset.id == clip.media_id)
                    .map(|asset| asset.duration)
                    .unwrap_or(0.0);
                let (uv_start, uv_end) = waveform_clip_uv(clip, media_duration);
                painter.with_clip_rect(clip_rect).image(
                    texture.id(),
                    clip_rect,
                    Rect::from_min_max(Pos2::new(uv_start, 0.0), Pos2::new(uv_end, 1.0)),
                    Color32::WHITE,
                );
            }
            let label_height = clip_rect.height().min(16.0).max(10.0);
            painter.rect_filled(
                Rect::from_min_size(clip_rect.min, Vec2::new(clip_rect.width(), label_height)),
                2.0,
                Color32::from_black_alpha(150),
            );
            let clip_painter = painter.with_clip_rect(clip_rect);
            clip_painter.text(
                clip_rect.left_center()
                    + Vec2::new(6.0, -clip_rect.height() * 0.5 + label_height * 0.5),
                Align2::LEFT_CENTER,
                asset_name,
                FontId::proportional(9.0),
                Color32::WHITE,
            );
            if clip_rect.width() > 78.0 {
                clip_painter.text(
                    clip_rect.right_center()
                        + Vec2::new(-5.0, -clip_rect.height() * 0.5 + label_height * 0.5),
                    Align2::RIGHT_CENTER,
                    format!("{:.1}s", clip.duration),
                    FontId::proportional(8.0),
                    Color32::from_gray(205),
                );
            }
            painter.rect_stroke(
                clip_rect,
                3.0,
                Stroke::new(
                    if selected { 2.0_f32 } else { 1.0_f32 },
                    if selected {
                        Color32::from_rgb(225, 245, 255)
                    } else {
                        tint.gamma_multiply(1.2_f32)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            if selected && clip_rect.width() >= 12.0 {
                for handle_x in [clip_rect.left() + 2.0, clip_rect.right() - 4.0] {
                    let handle = Rect::from_min_size(
                        Pos2::new(handle_x, clip_rect.center().y - 9.0),
                        Vec2::new(2.0, 18.0_f32.min(clip_rect.height() - 8.0).max(6.0)),
                    );
                    painter.rect_filled(handle, 1.0, Color32::WHITE);
                }
            }
            if clip_rect.width() >= 24.0
                && linked_counterpart(&self.clips, clip, self.video_tracks).is_some()
            {
                let link_center = Pos2::new(clip_rect.right() - 11.0, clip_rect.top() + 9.0);
                let link_color = Color32::from_rgb(125, 211, 252);
                painter.rect_stroke(
                    Rect::from_center_size(link_center + Vec2::new(-2.5, 0.0), Vec2::new(8.0, 6.0)),
                    2.0,
                    Stroke::new(1.2, link_color),
                    egui::StrokeKind::Inside,
                );
                painter.rect_stroke(
                    Rect::from_center_size(link_center + Vec2::new(2.5, 0.0), Vec2::new(8.0, 6.0)),
                    2.0,
                    Stroke::new(1.2, link_color),
                    egui::StrokeKind::Inside,
                );
            }
            let hit_rect = clip_rect.intersect(tracks_rect);
            let clip_response = ui.interact(
                hit_rect,
                ui.id().with(("clip-menu", clip.id)),
                Sense::click_and_drag(),
            );
            hit_rects.push((clip.id, hit_rect, clip_response.clone()));
            if let Some(pointer) = ui
                .ctx()
                .input(|input| input.pointer.hover_pos())
                .filter(|pointer| hit_rect.contains(*pointer))
            {
                if pointer.x <= clip_rect.left() + 8.0 || pointer.x >= clip_rect.right() - 8.0 {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
            }
            let clip_linked = linked_counterpart(&self.clips, clip, self.video_tracks).is_some();
            let clip_media_has_audio = self
                .media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .map(|asset| asset.has_audio)
                .unwrap_or(false);
            let clip_is_video_side = clip.track < self.video_tracks;
            let clip_audio_removable = clip_linked || (clip_is_video_side && clip_media_has_audio);
            clip_response.context_menu(|ui| {
                let muted = clip.volume <= 0.0;
                if ui
                    .button(format!("{} {}", icons::SCISSORS, self.t("tl.split_here")))
                    .clicked()
                {
                    clip_action = Some((clip.id, 4));
                    ui.close_menu();
                }
                if ui
                    .button(format!(
                        "{} {}",
                        icons::ARROW_FAT_DOWN,
                        self.t("tl.ripple_delete")
                    ))
                    .clicked()
                {
                    clip_action = Some((clip.id, 5));
                    ui.close_menu();
                }
                if clip.transition().is_some()
                    && ui
                        .button(format!(
                            "{} {}",
                            icons::LINK_BREAK,
                            self.t("tl.remove_transition")
                        ))
                        .clicked()
                {
                    clip_action = Some((clip.id, 12));
                    ui.close_menu();
                }
                if ui
                    .button(format!("{} {}", icons::COPY, self.t("tl.duplicate")))
                    .clicked()
                {
                    clip_action = Some((clip.id, 3));
                    ui.close_menu();
                }
                if ui
                    .button(format!(
                        "{} {}",
                        if muted {
                            icons::SPEAKER_HIGH
                        } else {
                            icons::SPEAKER_X
                        },
                        if muted {
                            self.t("tl.unmute")
                        } else {
                            self.t("tl.mute")
                        }
                    ))
                    .clicked()
                {
                    clip_action = Some((clip.id, 8));
                    ui.close_menu();
                }
                if ui
                    .button(format!("{} {}", icons::GAUGE, self.t("tl.change_speed")))
                    .clicked()
                {
                    clip_action = Some((clip.id, 9));
                    ui.close_menu();
                }
                if ui
                    .button(format!("{} {}", icons::TRASH, self.t("tl.delete")))
                    .clicked()
                {
                    clip_action = Some((clip.id, 6));
                    ui.close_menu();
                }
                if clip_is_video_side && clip_media_has_audio && !clip_linked {
                    if ui
                        .button(format!("{} {}", icons::LINK, self.t("tl.disconnect_audio")))
                        .clicked()
                    {
                        clip_action = Some((clip.id, 2));
                        ui.close_menu();
                    }
                }
                if clip_linked {
                    if ui
                        .button(format!("{} {}", icons::LINK_BREAK, self.t("tl.unlink")))
                        .clicked()
                    {
                        clip_action = Some((clip.id, 10));
                        ui.close_menu();
                    }
                }
                if clip_audio_removable {
                    if ui
                        .button(format!(
                            "{} {}",
                            icons::SPEAKER_X,
                            self.t("tl.remove_audio")
                        ))
                        .clicked()
                    {
                        clip_action = Some((clip.id, 11));
                        ui.close_menu();
                    }
                }
            });
        }
        for (media_id, path, duration, source_at) in timeline_thumbnail_requests {
            self.request_timeline_thumbnail(media_id, path, duration, source_at);
        }
        // Квадраты стыков: заполненный — переход есть, серый — нет. Клик
        // выбирает переход (или добавляет «Смешивание»); перетаскивание
        // плитки с вкладки «Переходы» применяет её вид к стыку.
        let pointer_pos = ui.ctx().input(|input| input.pointer.hover_pos());
        let pointer_released = ui.ctx().input(|input| input.pointer.primary_released());
        let mut drop_target: Option<u64> = None;
        let mut square_click: Option<u64> = None;
        for track in 0..self.video_tracks {
            let lane_top = lane_tops.get(track).copied().unwrap_or(ruler_h);
            let lane_h = lane_h_at(track);
            let mut row: Vec<&Clip> = self
                .clips
                .iter()
                .filter(|clip| {
                    clip.track == track
                        && self
                            .media
                            .iter()
                            .any(|asset| asset.id == clip.media_id && asset.has_video)
                })
                .collect();
            row.sort_by(|a, b| a.start.total_cmp(&b.start));
            for pair in row.windows(2) {
                let (left_clip, right_clip) = (pair[0], pair[1]);
                if left_clip.id == right_clip.id
                    || (left_clip.end() - right_clip.start).abs() > 0.02
                {
                    continue;
                }
                let x = left + ((right_clip.start - self.timeline_offset) as f32 * pps);
                if x < left || x > rect.right() {
                    continue;
                }
                let y = rect.top() + lane_top + lane_h * 0.5;
                let has_transition = right_clip.transition().is_some();
                let is_selected = self.selected_transition == Some(right_clip.id);
                let hovered_for_drop = self.transition_drag.is_some()
                    && pointer_pos.map_or(false, |pos| {
                        (pos.x - x).abs() <= 26.0
                            && pos.y >= rect.top() + lane_top
                            && pos.y <= rect.top() + lane_top + lane_h
                    });
                if hovered_for_drop {
                    drop_target = Some(right_clip.id);
                }
                let size = if hovered_for_drop {
                    17.0
                } else if is_selected {
                    14.0
                } else {
                    11.0
                };
                let square = Rect::from_center_size(Pos2::new(x, y), Vec2::splat(size));
                let response = ui.interact(
                    square,
                    ui.id().with(("junction-square", right_clip.id)),
                    Sense::click(),
                );
                let fill = if hovered_for_drop || is_selected || has_transition {
                    theme::ACCENT
                } else {
                    Color32::from_gray(90)
                };
                painter.rect_filled(square, 2.0, fill);
                painter.rect_stroke(
                    square.shrink(1.5),
                    1.0,
                    Stroke::new(1.0, Color32::from_white_alpha(170)),
                    egui::StrokeKind::Inside,
                );
                let tip = if has_transition {
                    format!(
                        "{} {}{}{}. {}",
                        self.t("tl.transition_tip_label"),
                        i18n::tr(lang, "media.quote_open"),
                        right_clip
                            .transition()
                            .map(|t| t.kind.label_for(lang))
                            .unwrap_or(""),
                        self.t("tl.quote_close"),
                        self.t("tl.transition_tip_suffix")
                    )
                } else {
                    self.t("tl.junction_hint").to_owned()
                };
                if response.clicked() {
                    square_click = Some(right_clip.id);
                }
                let _ = response.on_hover_text(tip);
            }
        }
        if self.transition_drag.is_some() && pointer_released {
            if let Some(right_id) = drop_target {
                if let Some(kind) = self.transition_drag.take() {
                    let duration = self
                        .clips
                        .iter()
                        .find(|clip| clip.id == right_id)
                        .and_then(|clip| clip.transition())
                        .map(|t| t.duration)
                        .unwrap_or(0.5);
                    self.apply_transition_to_junction(right_id, kind, duration, true);
                    self.status =
                        self.transition_added_status(right_id, self.t("tl.transition_applied"));
                }
            } else {
                self.transition_drag = None;
            }
        }
        if let Some(right_id) = square_click {
            self.selected_clip = Some(right_id);
            if self
                .clips
                .iter()
                .any(|clip| clip.id == right_id && clip.transition().is_some())
            {
                self.selected_transition = Some(right_id);
                self.apply_all_confirm = false;
            } else {
                self.apply_transition_to_junction(
                    right_id,
                    crate::media::TransitionKind::Crossfade,
                    0.5,
                    true,
                );
                self.status = self.transition_added_status(right_id, self.t("tl.transition_added"));
            }
        }
        if let Some((id, action)) = clip_action {
            self.selected_clip = Some(id);
            match action {
                1 => {
                    if let Some(media_id) = self
                        .clips
                        .iter()
                        .find(|clip| clip.id == id)
                        .map(|clip| clip.media_id)
                    {
                        self.select_source_media(media_id);
                    }
                }
                2 => self.detach_audio(id),
                3 => self.duplicate_clip(id),
                4 => self.split_selected(),
                5 => self.ripple_delete_selected(),
                6 => self.delete_selected(),
                12 => {
                    self.remove_transition_at(id, true);
                    self.status = self.t("tl.transition_removed").into();
                }
                7 => {
                    if let Some(path) = self
                        .clips
                        .iter()
                        .find(|clip| clip.id == id)
                        .and_then(|clip| self.media.iter().find(|asset| asset.id == clip.media_id))
                        .map(|asset| asset.path.clone())
                    {
                        reveal_in_file_manager(&path);
                    }
                }
                8 => {
                    let locked = self
                        .clips
                        .iter()
                        .find(|clip| clip.id == id)
                        .is_some_and(|clip| self.track_locked(clip.track));
                    if locked {
                        self.status = self.t("tl.track_locked_status").into();
                    } else {
                        self.remember_edit();
                        if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == id) {
                            clip.volume = if clip.volume > 0.0 { 0.0 } else { 1.0 };
                        }
                        self.seek_timeline();
                    }
                }
                9 => {
                    if let Some(clip) = self.clips.iter().find(|clip| clip.id == id).cloned() {
                        let new_speed = match (clip.speed * 100.0).round() as i32 {
                            100 => 125,
                            125 => 150,
                            150 => 50,
                            _ => 100,
                        } as f64
                            / 100.0;
                        match self.apply_clip_speed(id, new_speed, false) {
                            Ok(()) => {
                                self.status =
                                    format!("{} {:.2}×", self.t("tl.clip_speed_label"), new_speed)
                            }
                            Err(error) => self.status = error,
                        }
                        self.seek_timeline();
                    }
                }
                10 => self.unlink_clip(id),
                11 => self.remove_clip_audio(id),
                _ => {}
            }
        }
        for marker in &self.markers {
            let x = left + (marker.at - self.timeline_offset) as f32 * pps;
            if x < left || x > rect.right() {
                continue;
            }
            let color = Color32::from_rgb(marker.color[0], marker.color[1], marker.color[2]);
            painter.line_segment(
                [Pos2::new(x, rect.top() + 2.0), Pos2::new(x, rect.bottom())],
                Stroke::new(1.4_f32, color),
            );
            painter.circle_filled(Pos2::new(x, rect.top() + 3.0), 4.0, color);
            painter.text(
                Pos2::new(x + 5.0, rect.top() + 16.0),
                Align2::LEFT_CENTER,
                &marker.label,
                FontId::proportional(9.0),
                color,
            );
        }
        if self.trim_tool != TrimTool::Selection {
            if let Some(clip) = self
                .selected_clip
                .and_then(|id| self.clips.iter().find(|candidate| candidate.id == id))
            {
                let highlight = Color32::from_rgb(245, 197, 66);
                for edge_time in [clip.start, clip.end()] {
                    let x = left + ((edge_time - self.timeline_offset) as f32 * pps);
                    if x >= left && x <= rect.right() {
                        painter.line_segment(
                            [
                                Pos2::new(x, rect.top() + ruler_h),
                                Pos2::new(x, rect.bottom()),
                            ],
                            Stroke::new(2.0_f32, highlight),
                        );
                    }
                }
                painter.text(
                    Pos2::new(left + 6.0, rect.top() + ruler_h + 10.0),
                    Align2::LEFT_CENTER,
                    format!(
                        "{} {}",
                        self.t("tl.tool_label"),
                        self.trim_tool.label_for(lang)
                    ),
                    FontId::proportional(10.0),
                    highlight,
                );
            }
        }
        let play_x = left + (self.playhead - self.timeline_offset) as f32 * pps;
        let playhead_color = theme::PLAYHEAD;
        painter.line_segment(
            [
                Pos2::new(play_x, rect.top()),
                Pos2::new(play_x, rect.bottom()),
            ],
            Stroke::new(1.5_f32, playhead_color),
        );
        if (left..=rect.right()).contains(&play_x) {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(play_x - 6.0, rect.top()),
                    Pos2::new(play_x + 6.0, rect.top()),
                    Pos2::new(play_x, rect.top() + 9.0),
                ],
                playhead_color,
                Stroke::NONE,
            ));
            let badge_center_x = play_x.clamp(left + 43.0, rect.right() - 43.0);
            let badge = Rect::from_center_size(
                Pos2::new(badge_center_x, rect.top() + ruler_h * 0.5),
                Vec2::new(82.0, 17.0),
            );
            painter.rect_filled(badge, 3.0, Color32::from_rgb(92, 42, 42));
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                format_timecode(self.playhead, self.fps),
                FontId::monospace(9.0),
                Color32::WHITE,
            );
        }
        let clips_draggable = !matches!(self.trim_tool, TrimTool::Hand | TrimTool::Zoom);
        if let Some((clip_id, clip_rect, _)) = hit_rects
            .iter()
            .find(|(_, _, clip_response)| clip_response.drag_started() && clips_draggable)
        {
            if let Some(pointer) = ui.ctx().input(|input| input.pointer.interact_pos()) {
                if clip_rect.contains(pointer) {
                    let dragged = self.clips.iter().find(|clip| clip.id == *clip_id).cloned();
                    if let Some(dragged) = dragged {
                        if let Some(error) = self.clip_edit_error(&dragged) {
                            self.status = error;
                        } else {
                            self.stop_playback();
                            self.remember_edit();
                            self.selected_clip = Some(*clip_id);
                            let edge = 8.0;
                            let near_left = pointer.x < clip_rect.left() + edge;
                            let near_right = pointer.x > clip_rect.right() - edge;
                            let (mode, roll_left_id) = match self.trim_tool {
                                TrimTool::Selection => (
                                    if near_left {
                                        DragMode::TrimStart
                                    } else if near_right {
                                        DragMode::TrimEnd
                                    } else {
                                        DragMode::Move
                                    },
                                    None,
                                ),
                                TrimTool::Hand | TrimTool::Zoom => (DragMode::Move, None),
                                TrimTool::Slip => (DragMode::Slip, None),
                                TrimTool::Slide => (DragMode::Slide, None),
                                TrimTool::Roll => {
                                    if near_right {
                                        match right_neighbor_clip(&self.clips, &dragged) {
                                            Some(_) => (DragMode::Roll, Some(dragged.id)),
                                            None => (DragMode::Move, None),
                                        }
                                    } else if near_left {
                                        match left_neighbor_clip(&self.clips, &dragged) {
                                            Some(left) => (DragMode::Roll, Some(left.id)),
                                            None => (DragMode::Move, None),
                                        }
                                    } else {
                                        (DragMode::Move, None)
                                    }
                                }
                            };
                            let media_duration = |media_id: u64| {
                                self.media
                                    .iter()
                                    .find(|asset| asset.id == media_id)
                                    .map(|asset| asset.duration)
                                    .unwrap_or(f64::MAX)
                            };
                            let linked =
                                linked_counterpart(&self.clips, &dragged, self.video_tracks).map(
                                    |partner| {
                                        (
                                            partner.id,
                                            DragSnapshot {
                                                start: partner.start,
                                                source_in: partner.source_in,
                                                duration: partner.duration,
                                                speed: partner.speed,
                                                track: partner.track,
                                                source_duration: media_duration(partner.media_id),
                                            },
                                        )
                                    },
                                );
                            let baseline = self.clips.clone();
                            self.drag = Some(DragState {
                                clip_id: *clip_id,
                                mode,
                                pointer_x: pointer.x,
                                start: dragged.start,
                                source_in: dragged.source_in,
                                duration: dragged.duration,
                                track: dragged.track,
                                linked,
                                baseline,
                                roll_left_id,
                            });
                        }
                    }
                }
            }
        }
        if matches!(self.trim_tool, TrimTool::Hand | TrimTool::Zoom) {
            let pointer = ui.ctx().input(|input| input.pointer.interact_pos());
            let primary_down = ui.ctx().input(|input| input.pointer.primary_down());
            let escape = ui.ctx().input(|input| input.key_pressed(egui::Key::Escape));
            match self.view_drag {
                Some(ViewDrag::Pan { last_x }) => {
                    if primary_down && !escape {
                        if let Some(pos) = pointer {
                            self.timeline_offset = (self.timeline_offset
                                - (pos.x - last_x) as f64 / pps as f64)
                                .max(0.0);
                            self.view_drag = Some(ViewDrag::Pan { last_x: pos.x });
                        }
                    } else {
                        self.view_drag = None;
                    }
                }
                Some(ViewDrag::Zoom {
                    start_x,
                    start_time,
                }) => {
                    if let Some(pos) = pointer {
                        if (pos.x - start_x).abs() >= 4.0 {
                            let band = Rect::from_min_max(
                                Pos2::new(start_x.min(pos.x), rect.top()),
                                Pos2::new(start_x.max(pos.x), rect.bottom()),
                            );
                            painter.rect_stroke(
                                band,
                                0.0,
                                Stroke::new(1.0, theme::ACCENT),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                    if !primary_down || pointer.is_none() {
                        if !escape {
                            if let Some(pos) = pointer {
                                let end_time =
                                    timeline_time_at_x(pos.x, left, self.timeline_offset, pps);
                                if let Some((from, zoom)) =
                                    zoom_range(start_time, end_time, rect.right() - left)
                                {
                                    self.timeline_offset = from;
                                    self.zoom = zoom;
                                }
                            }
                        }
                        self.view_drag = None;
                    }
                }
                None => {
                    if primary_down {
                        if let Some(pos) = pointer {
                            let below_ruler = pos.y >= rect.top() + ruler_h;
                            let started = response.drag_started()
                                || hit_rects.iter().any(|(_, _, r)| r.drag_started());
                            if below_ruler && rect.contains(pos) && started {
                                self.view_drag = Some(match self.trim_tool {
                                    TrimTool::Hand => ViewDrag::Pan { last_x: pos.x },
                                    _ => ViewDrag::Zoom {
                                        start_x: pos.x,
                                        start_time: timeline_time_at_x(
                                            pos.x,
                                            left,
                                            self.timeline_offset,
                                            pps,
                                        ),
                                    },
                                });
                            }
                        }
                    }
                }
            }
            if !primary_down {
                self.view_drag = None;
            }
            let cursor = match self.trim_tool {
                TrimTool::Hand => {
                    if matches!(self.view_drag, Some(ViewDrag::Pan { .. })) {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    }
                }
                _ => egui::CursorIcon::Crosshair,
            };
            if pointer.is_some_and(|pos| rect.contains(pos)) {
                ui.ctx().set_cursor_icon(cursor);
            }
        } else {
            self.view_drag = None;
        }
        if response.dragged()
            || hit_rects
                .iter()
                .any(|(_, _, clip_response)| clip_response.dragged())
        {
            if let (Some(pointer), Some(drag)) = (
                ui.ctx().input(|input| input.pointer.interact_pos()),
                self.drag.clone(),
            ) {
                if matches!(drag.mode, DragMode::Roll | DragMode::Slip | DragMode::Slide) {
                    let delta = (pointer.x - drag.pointer_x) as f64 / pps as f64;
                    let media_duration = |media_id: u64| {
                        self.media
                            .iter()
                            .find(|asset| asset.id == media_id)
                            .map(|asset| asset.duration)
                            .unwrap_or(f64::MAX)
                    };
                    let result = match drag.mode {
                        DragMode::Roll => match drag.roll_left_id {
                            Some(left_id) => roll_edit_at(
                                &drag.baseline,
                                left_id,
                                delta,
                                self.fps,
                                &media_duration,
                                self.video_tracks,
                                &self.tracks,
                            ),
                            None => Err(self.t("tl.roll_drag_error").into()),
                        },
                        DragMode::Slip => slip_clip_by(
                            &drag.baseline,
                            drag.clip_id,
                            delta,
                            self.fps,
                            &media_duration,
                            self.video_tracks,
                            &self.tracks,
                        ),
                        _ => slide_clip_by(
                            &drag.baseline,
                            drag.clip_id,
                            delta,
                            self.fps,
                            &media_duration,
                            self.video_tracks,
                            &self.tracks,
                        ),
                    };
                    match result {
                        Ok(clips) => self.clips = clips,
                        Err(error) => self.status = error,
                    }
                }
            }
        }
        if response.dragged()
            || hit_rects
                .iter()
                .any(|(_, _, clip_response)| clip_response.dragged())
        {
            if let (Some(pointer), Some(drag)) = (
                ui.ctx().input(|input| input.pointer.interact_pos()),
                self.drag.clone().filter(|drag| {
                    matches!(
                        drag.mode,
                        DragMode::Move | DragMode::TrimStart | DragMode::TrimEnd
                    )
                }),
            ) {
                let delta = (pointer.x - drag.pointer_x) as f64 / pps as f64;
                let source_duration = self
                    .clips
                    .iter()
                    .find(|clip| clip.id == drag.clip_id)
                    .and_then(|clip| self.media.iter().find(|asset| asset.id == clip.media_id))
                    .map(|asset| asset.duration)
                    .unwrap_or(f64::MAX);
                let mut moved_start = (drag.start + delta).max(0.0);
                if self.snapping && matches!(drag.mode, DragMode::Move) {
                    let mut targets = vec![0.0, self.playhead];
                    for other in self.clips.iter().filter(|clip| clip.id != drag.clip_id) {
                        targets.extend([other.start, other.end()]);
                    }
                    if let Some(target) = targets
                        .into_iter()
                        .min_by(|a, b| (a - moved_start).abs().total_cmp(&(b - moved_start).abs()))
                    {
                        if (target - moved_start).abs() < 0.12 {
                            moved_start = target;
                        }
                    }
                }
                if let Some(current) = self.clips.iter().find(|clip| clip.id == drag.clip_id) {
                    let current_track = current.track;
                    let is_video = clip_drag_is_video(
                        self.media
                            .iter()
                            .find(|asset| asset.id == current.media_id)
                            .map(|asset| asset.has_video),
                        current_track,
                        self.video_tracks,
                    );
                    let target_track = if matches!(drag.mode, DragMode::Move) {
                        let requested =
                            timeline_track_at_offset(pointer.y - rect.top(), &lane_tops)
                                .min(track_count.saturating_sub(1));
                        if is_video {
                            requested.min(self.video_tracks.saturating_sub(1))
                        } else {
                            self.video_tracks
                                + requested
                                    .saturating_sub(self.video_tracks)
                                    .min(self.audio_tracks.saturating_sub(1))
                        }
                    } else {
                        current_track
                    };
                    let (candidate_start, candidate_source_in, candidate_duration) = match drag.mode
                    {
                        DragMode::Move => (moved_start, drag.source_in, drag.duration),
                        DragMode::TrimStart => drag_trim_start_values(
                            drag.start,
                            drag.source_in,
                            drag.duration,
                            current.speed,
                            delta,
                        ),
                        DragMode::TrimEnd => drag_trim_end_values(
                            drag.start,
                            drag.source_in,
                            drag.duration,
                            current.speed,
                            source_duration,
                            delta,
                        ),
                        // Сюда попадают только Move/Trim (см. фильтр выше);
                        // Roll/Slip/Slide обслуживаются baseline-блоком.
                        DragMode::Roll | DragMode::Slip | DragMode::Slide => {
                            (drag.start, drag.source_in, drag.duration)
                        }
                    };
                    if target_track == 0
                        && v1_clip_conflicts(
                            &self.clips,
                            drag.clip_id,
                            candidate_start,
                            candidate_duration,
                        )
                    {
                        self.status = self.t("tl.v1_overlap_error").into();
                    } else {
                        let drag_orig = DragSnapshot {
                            start: drag.start,
                            source_in: drag.source_in,
                            duration: drag.duration,
                            speed: current.speed,
                            track: drag.track,
                            source_duration,
                        };
                        let mut linked_candidate: Option<(u64, f64, f64, f64, usize)> = None;
                        let mut linked_error: Option<String> = None;
                        if let Some((partner_id, partner_orig)) = drag.linked {
                            match linked_drag_candidate(
                                drag.mode,
                                drag_orig,
                                (candidate_start, candidate_source_in, candidate_duration),
                                partner_orig,
                                delta,
                            ) {
                                Some((
                                    partner_start,
                                    partner_source_in,
                                    partner_duration,
                                    partner_track,
                                )) => {
                                    if partner_track == 0
                                        && v1_clip_conflicts(
                                            &self.clips,
                                            partner_id,
                                            partner_start,
                                            partner_duration,
                                        )
                                    {
                                        linked_error = Some(self.t("tl.linked_v1_error").into());
                                    } else {
                                        linked_candidate = Some((
                                            partner_id,
                                            partner_start,
                                            partner_source_in,
                                            partner_duration,
                                            partner_track,
                                        ));
                                    }
                                }
                                None => linked_error = Some(self.t("tl.linked_sync_error").into()),
                            }
                        }
                        if let Some(error) = linked_error {
                            self.status = error;
                        } else {
                            if let Some(clip) =
                                self.clips.iter_mut().find(|clip| clip.id == drag.clip_id)
                            {
                                clip.track = target_track;
                                clip.start = candidate_start;
                                clip.source_in = candidate_source_in;
                                clip.duration = candidate_duration;
                            }
                            if let Some((
                                partner_id,
                                partner_start,
                                partner_source_in,
                                partner_duration,
                                partner_track,
                            )) = linked_candidate
                            {
                                if let Some(partner) =
                                    self.clips.iter_mut().find(|clip| clip.id == partner_id)
                                {
                                    partner.track = partner_track;
                                    partner.start = partner_start;
                                    partner.source_in = partner_source_in;
                                    partner.duration = partner_duration;
                                }
                            }
                        }
                    }
                }
            }
        }
        if response.drag_stopped()
            || hit_rects
                .iter()
                .any(|(_, _, clip_response)| clip_response.drag_stopped())
        {
            if let Some(drag) = self.drag.take() {
                if matches!(drag.mode, DragMode::Move)
                    && ui.ctx().input(|input| input.modifiers.alt)
                {
                    self.finish_alt_drag_duplicate(&drag);
                }
            }
            self.seek_timeline();
        }
        if let (Some(id), Some(pointer)) = (
            self.media_drag,
            ui.ctx().input(|input| input.pointer.hover_pos()),
        ) {
            if let Some(asset) = self.media.iter().find(|asset| asset.id == id) {
                let layer = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    egui::Id::new("media-drag-ghost"),
                ));
                let ghost =
                    Rect::from_min_size(pointer + Vec2::new(16.0, 16.0), Vec2::new(210.0, 44.0));
                layer.rect_filled(ghost, 6.0, Color32::from_rgba_unmultiplied(28, 58, 52, 235));
                layer.rect_stroke(
                    ghost,
                    6.0,
                    Stroke::new(1.5_f32, Color32::from_rgb(81, 228, 157)),
                    egui::StrokeKind::Inside,
                );
                layer.text(
                    ghost.left_center() + Vec2::new(10.0, -5.0),
                    Align2::LEFT_CENTER,
                    asset.name(),
                    FontId::proportional(11.0),
                    Color32::WHITE,
                );
                layer.text(
                    ghost.left_center() + Vec2::new(10.0, 12.0),
                    Align2::LEFT_CENTER,
                    format!(
                        "{} {}",
                        format_duration(asset.duration),
                        self.t("tl.seconds_suffix")
                    ),
                    FontId::proportional(9.0),
                    Color32::from_gray(190),
                );
            }
        }
        if self.media_drag.is_none() {
            if let (Some(path), Some(pointer)) = (
                self.pending_drag_path.as_ref(),
                ui.ctx().input(|input| input.pointer.hover_pos()),
            ) {
                let layer = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    egui::Id::new("browser-drag-ghost"),
                ));
                let ghost =
                    Rect::from_min_size(pointer + Vec2::new(16.0, 16.0), Vec2::new(210.0, 44.0));
                layer.rect_filled(ghost, 6.0, Color32::from_rgba_unmultiplied(28, 58, 52, 235));
                layer.rect_stroke(
                    ghost,
                    6.0,
                    Stroke::new(1.5_f32, Color32::from_rgb(81, 228, 157)),
                    egui::StrokeKind::Inside,
                );
                layer.text(
                    ghost.left_center() + Vec2::new(10.0, 0.0),
                    Align2::LEFT_CENTER,
                    path.file_name().unwrap_or_default().to_string_lossy(),
                    FontId::proportional(11.0),
                    Color32::WHITE,
                );
                layer.text(
                    ghost.left_center() + Vec2::new(10.0, 15.0),
                    Align2::LEFT_CENTER,
                    self.t("tl.preparing_media"),
                    FontId::proportional(9.0),
                    Color32::from_gray(190),
                );
            }
        }
        if response.clicked()
            || hit_rects
                .iter()
                .any(|(_, _, clip_response)| clip_response.clicked())
        {
            if let Some(pointer) = ui
                .ctx()
                .input(|input| input.pointer.interact_pos())
                .filter(|pointer| pointer.y >= rect.top() + ruler_h && pointer.x >= left)
            {
                self.playhead = timeline_time_at_x(pointer.x, left, self.timeline_offset, pps);
                self.project_dirty = true;
                if let Some((id, _, _)) = hit_rects
                    .iter()
                    .find(|(_, clip_rect, _)| clip_rect.contains(pointer))
                {
                    self.selected_clip = Some(*id);
                }
                self.seek_timeline();
            }
        }
    }
}
