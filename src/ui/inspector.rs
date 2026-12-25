//! Инспектор редактора: клип на страницах «Монтаж» и «Цвет», микшер
//! на странице «Звук». Методы — на `KadrixApp` из корня.

use crate::*;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;
use std::sync::atomic::Ordering;

/// Редактор одной кривой: поле с сеткой, диагональю и ломаной по точкам.
/// Перетаскивание ближайшей точки (в пределах 20 px) двигает её,
/// двойной клик добавляет точку, правый клик по полю убирает
/// ближайшую (минимум две точки — см. media::curve_remove_nearest).
/// При `enabled == false` только рисует. Возвращает «изменилась».
fn draw_curve_plot(
    ui: &mut egui::Ui,
    points: &mut Vec<(f64, f64)>,
    color: Color32,
    enabled: bool,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), 100.0),
        egui::Sense::click_and_drag(),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, theme::BG_APP);
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    for fraction in [0.25f32, 0.5, 0.75] {
        let vertical_x = rect.left() + rect.width() * fraction;
        let horizontal_y = rect.top() + rect.height() * fraction;
        let grid = Stroke::new(1.0, Color32::from_white_alpha(18));
        painter.line_segment(
            [
                Pos2::new(vertical_x, rect.top()),
                Pos2::new(vertical_x, rect.bottom()),
            ],
            grid,
        );
        painter.line_segment(
            [
                Pos2::new(rect.left(), horizontal_y),
                Pos2::new(rect.right(), horizontal_y),
            ],
            grid,
        );
    }
    let to_screen = |point: (f64, f64)| {
        Pos2::new(
            rect.left() + point.0 as f32 * rect.width(),
            rect.bottom() - point.1 as f32 * rect.height(),
        )
    };
    painter.line_segment(
        [to_screen((0.0, 0.0)), to_screen((1.0, 1.0))],
        Stroke::new(1.0, Color32::from_white_alpha(50)),
    );
    let mut sorted = points.clone();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut line_points: Vec<Pos2> = Vec::new();
    if let Some(first) = sorted.first() {
        line_points.push(to_screen((0.0, first.1)));
    }
    line_points.extend(sorted.iter().map(|point| to_screen(*point)));
    if let Some(last) = sorted.last() {
        line_points.push(to_screen((1.0, last.1)));
    }
    for pair in line_points.windows(2) {
        painter.line_segment([pair[0], pair[1]], Stroke::new(2.0, color));
    }
    for point in points.iter() {
        let center = to_screen(*point);
        painter.circle_filled(center, 4.0, color);
        painter.circle_stroke(center, 4.0, Stroke::new(1.0, Color32::WHITE));
    }
    if !enabled || !response.hovered() {
        return false;
    }
    let Some(pointer_pos) = ui.input(|input| input.pointer.interact_pos()) else {
        return false;
    };
    let nx = ((pointer_pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
    let ny = (1.0 - (pointer_pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0) as f64;
    if response.double_clicked() {
        *points = media::curve_insert_point(points, nx, ny);
        return true;
    }
    if response.dragged() {
        let mut best: Option<usize> = None;
        let mut best_distance = 20.0f32;
        for (index, point) in points.iter().enumerate() {
            let distance = (to_screen(*point) - pointer_pos).length();
            if distance < best_distance {
                best_distance = distance;
                best = Some(index);
            }
        }
        if let Some(index) = best {
            let moved = (nx, ny);
            if points[index] != moved {
                points[index] = moved;
                points.sort_by(|a, b| a.0.total_cmp(&b.0));
                return true;
            }
        }
        return false;
    }
    if ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Secondary)) {
        let before = points.len();
        *points = media::curve_remove_nearest(points, nx, ny);
        return points.len() != before;
    }
    false
}

/// Линейная доля метра по пику: −60 дБ = 0, 0 дБ = 1.
fn meter_frac(peak: f32) -> f32 {
    if peak <= 0.0001 {
        0.0
    } else {
        ((20.0 * peak.log10() + 60.0) / 60.0).clamp(0.0, 1.0)
    }
}

impl KadrixApp {
    pub(crate) fn draw_inspector_ui(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.x = 4.0;
        let title = match self.workspace {
            Workspace::Montage => self.t("insp.ws_inspector"),
            Workspace::Color => self.t("insp.ws_color"),
            Workspace::Sound => self.t("insp.ws_sound"),
            Workspace::Export => self.t("insp.ws_export"),
        };
        ui.label(egui::RichText::new(title).size(14.0).strong());
        ui.separator();
        if self.workspace == Workspace::Export {
            self.draw_export_workspace_ui(ui);
            return;
        }
        if self.workspace == Workspace::Sound {
            let selected_index = self
                .selected_clip
                .and_then(|id| self.clips.iter().position(|clip| clip.id == id));
            self.draw_sound_workspace_ui(ui, selected_index);
            return;
        }
        let Some(clip_id) = self.selected_clip else {
            ui.label(self.t("insp.select_clip"));
            return;
        };
        let Some(index) = self.clips.iter().position(|clip| clip.id == clip_id) else {
            return;
        };
        let clip_locked = self.track_locked(self.clips[index].track);
        if clip_locked {
            ui.colored_label(
                theme::WARNING,
                format!(
                    "{} {} {}",
                    self.t("tl.track_status_label"),
                    track_label(self.clips[index].track, self.video_tracks),
                    self.t("insp.track_locked_suffix")
                ),
            );
        }
        self.draw_transition_section(ui);
        let asset = self
            .media
            .iter()
            .find(|asset| asset.id == self.clips[index].media_id)
            .cloned();
        if let Some(asset) = asset {
            ui.label(egui::RichText::new(asset.name()).strong());
            ui.label(format!(
                "{} {:.2} {}",
                self.t("insp.source_duration_label"),
                asset.duration,
                self.t("tl.seconds_suffix")
            ));
            if asset.has_video {
                ui.separator();
                ui.label(egui::RichText::new(self.t("insp.proxy_title")).strong());
                let proxy_path = media::proxy_path(&asset.path);
                let proxy_exists = proxy_path.is_file();
                ui.label(if proxy_exists {
                    format!(
                        "{} {}",
                        self.t("insp.proxy_ready_label"),
                        proxy_path.display()
                    )
                } else {
                    self.t("insp.proxy_none").to_string()
                });
                let mut use_proxies = self.use_proxies;
                if ui
                    .checkbox(&mut use_proxies, self.t("insp.use_proxies"))
                    .changed()
                {
                    self.use_proxies = use_proxies;
                    self.project_dirty = true;
                    self.seek_timeline();
                }
                let generating_this =
                    self.proxy_media_id == Some(asset.id) && self.proxy_worker.is_some();
                if generating_this {
                    let fraction = self
                        .proxy_progress
                        .lock()
                        .map(|progress| *progress)
                        .unwrap_or(0.0);
                    ui.label(format!(
                        "{} {:.0}%",
                        self.t("insp.proxy_generating_label"),
                        fraction * 100.0
                    ));
                    ui.add(
                        egui::ProgressBar::new(fraction.clamp(0.0, 1.0) as f32)
                            .desired_width(180.0),
                    );
                    if ui.button(self.t("insp.proxy_cancel")).clicked() {
                        self.proxy_cancel.store(true, Ordering::Release);
                        self.status = self.t("insp.proxy_cancel_status").into();
                    }
                } else if ui
                    .button(if proxy_exists {
                        self.t("insp.proxy_recreate")
                    } else {
                        self.t("insp.proxy_create")
                    })
                    .clicked()
                {
                    self.start_proxy_generation(asset.id, proxy_exists);
                }
            }
        }
        if self.workspace == Workspace::Color {
            self.draw_color_workspace_ui(ui, index, clip_id, clip_locked);
            return;
        }
        ui.separator();
        ui.label(egui::RichText::new(self.t("insp.transform")).strong());
        self.draw_transform_controls(ui, index, clip_locked);
        ui.separator();
        ui.label(egui::RichText::new(self.t("media.clip_effects")).strong());
        self.draw_effect_controls(ui, index, clip_id, clip_locked);
        ui.separator();
        self.draw_layer_composite_controls(ui, index, clip_id, clip_locked);
        let source_duration = self
            .media
            .iter()
            .find(|asset| asset.id == self.clips[index].media_id)
            .map(|asset| asset.duration)
            .unwrap_or_else(|| {
                let clip = &self.clips[index];
                clip.source_in + clip.duration.max(0.0) * clip_speed_or_one(clip.speed)
            });
        let mut start = self.clips[index].source_in as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut start, 0.0..=(source_duration - 0.05).max(0.0) as f32)
                    .text(self.t("insp.source_start")),
            )
            .changed()
        {
            let clip_id = self.clips[index].id;
            match self.apply_clip_source_start(clip_id, start as f64) {
                Ok(()) => self.seek_timeline(),
                Err(error) => self.status = error,
            }
        }
        ui.label(format!(
            "{} {:.2} {}",
            self.t("insp.position_label"),
            self.clips[index].start,
            self.t("tl.seconds_suffix")
        ));
        ui.label(format!(
            "{} {:.2} {}",
            self.t("insp.length_label"),
            self.clips[index].duration,
            self.t("tl.seconds_suffix")
        ));
        let mut speed = self.clips[index].speed as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut speed, 0.25..=4.0).text(self.t("insp.speed")),
            )
            .changed()
        {
            let clip_id = self.clips[index].id;
            match self.apply_clip_speed(clip_id, speed as f64, true) {
                Ok(()) => self.seek_timeline(),
                Err(error) => self.status = error,
            }
        }
        ui.separator();
        ui.label(egui::RichText::new(self.t("insp.text_title")).strong());
        let mut title = self.clips[index].title.clone();
        if ui
            .add_enabled(!clip_locked, egui::TextEdit::singleline(&mut title))
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].title = title;
            self.seek_timeline();
        }
        let mut title_size = self.clips[index].title_size as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut title_size, 16.0..=120.0).text(self.t("insp.title_size")),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].title_size = title_size as u32;
            self.seek_timeline();
        }
        if self.clips[index].title.trim().is_empty() {
            ui.label(
                egui::RichText::new(self.t("insp.title_hint"))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
            );
        } else {
            self.draw_text_style_controls(index, ui, clip_locked);
        }
        if linked_counterpart(&self.clips, &self.clips[index], self.video_tracks).is_some() {
            ui.separator();
            ui.label(format!("{} {}", icons::LINK, self.t("insp.linked_note")));
            if ui
                .button(format!("{} {}", icons::LINK_BREAK, self.t("tl.unlink")))
                .clicked()
            {
                self.unlink_clip(clip_id);
            }
            if ui
                .button(format!(
                    "{} {}",
                    icons::SPEAKER_X,
                    self.t("insp.remove_audio_note")
                ))
                .clicked()
            {
                self.remove_clip_audio(clip_id);
            }
        }
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
    }

    /// Стиль титра выбранного клипа: цвет/позиция/выравнивание,
    /// обводка, тень, подложка, анимации, 2.5D-объём и пульс по
    /// битам. Правки — коалесцированный undo + seek, как у прочих
    /// контролов клипа.
    fn draw_text_style_controls(&mut self, index: usize, ui: &mut egui::Ui, clip_locked: bool) {
        let mut style = self.clips[index].resolved_text_style().sanitized();
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(self.t("insp.txt_color"));
            let mut color = style.color;
            let picked = self.text_rgb_button(ui, &mut color);
            if !clip_locked && picked {
                style.color = color;
                changed = true;
            }
        });
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut style.y_pos, 0.05..=0.95).text(self.t("insp.txt_vertical")),
            )
            .changed()
        {
            changed = true;
        }
        ui.horizontal(|ui| {
            ui.label(self.t("insp.txt_align"));
            let (align_left, align_center, align_right) = (
                self.t("insp.txt_align_left"),
                self.t("insp.txt_align_center"),
                self.t("insp.txt_align_right"),
            );
            let align_label = match style.align {
                media::TextAlign::Left => align_left,
                media::TextAlign::Center => align_center,
                media::TextAlign::Right => align_right,
            };
            egui::ComboBox::from_id_salt("text-align")
                .selected_text(align_label)
                .show_ui(ui, |ui| {
                    for (value, label) in [
                        (media::TextAlign::Left, align_left),
                        (media::TextAlign::Center, align_center),
                        (media::TextAlign::Right, align_right),
                    ] {
                        if ui.selectable_label(style.align == value, label).clicked() {
                            style.align = value;
                            changed = true;
                        }
                    }
                });
        });
        ui.horizontal(|ui| {
            ui.label(self.t("insp.txt_font"));
            let font_default = self.t("insp.txt_font_default");
            if clip_locked {
                ui.label(font_default);
            } else {
                let fonts: Vec<(String, String)> = self
                    .title_fonts()
                    .iter()
                    .map(|font| (font.name.clone(), font.path.to_string_lossy().into_owned()))
                    .collect();
                let selected_text = match &style.font {
                    Some(path) => std::path::Path::new(path)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.clone()),
                    None => font_default.to_string(),
                };
                egui::ComboBox::from_id_salt("text-font")
                    .selected_text(selected_text)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(style.font.is_none(), font_default)
                            .clicked()
                        {
                            style.font = None;
                            changed = true;
                        }
                        for (name, path) in &fonts {
                            let selected = style.font.as_deref() == Some(path.as_str());
                            if ui.selectable_label(selected, name).clicked() {
                                style.font = Some(path.clone());
                                changed = true;
                            }
                        }
                    });
            }
        });
        if let Some(path) = &style.font {
            if !std::path::Path::new(path).is_file() {
                ui.label(
                    egui::RichText::new(self.t("insp.txt_font_missing"))
                        .size(12.0)
                        .color(egui::Color32::from_rgb(230, 170, 60)),
                );
            }
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Slider::new(&mut style.outline_width, 0.0..=20.0)
                        .text(self.t("insp.txt_outline")),
                )
                .changed()
            {
                changed = true;
            }
            if style.outline_width > 0.05 {
                let mut color = style.outline_color;
                let picked = self.text_rgb_button(ui, &mut color);
                if !clip_locked && picked {
                    style.outline_color = color;
                    changed = true;
                }
            }
        });
        if ui
            .add_enabled(
                !clip_locked,
                egui::Checkbox::new(&mut style.shadow, self.t("insp.txt_shadow")),
            )
            .changed()
        {
            changed = true;
        }
        if style.shadow {
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Slider::new(&mut style.shadow_offset, 0.0..=24.0)
                        .text(self.t("insp.txt_shadow_offset")),
                )
                .changed()
            {
                changed = true;
            }
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Slider::new(&mut style.shadow_alpha, 0.0..=1.0)
                        .text(self.t("insp.txt_shadow_alpha")),
                )
                .changed()
            {
                changed = true;
            }
        }
        if ui
            .add_enabled(
                !clip_locked,
                egui::Checkbox::new(&mut style.box_enabled, self.t("insp.txt_box")),
            )
            .changed()
        {
            changed = true;
        }
        if style.box_enabled {
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Slider::new(&mut style.box_alpha, 0.0..=1.0)
                        .text(self.t("insp.txt_box_alpha")),
                )
                .changed()
            {
                changed = true;
            }
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Slider::new(&mut style.box_border, 0.0..=32.0)
                        .text(self.t("insp.txt_box_border")),
                )
                .changed()
            {
                changed = true;
            }
        }
        ui.horizontal(|ui| {
            ui.label(self.t("insp.txt_in_label"));
            let (anim_none, anim_fade, anim_pop, anim_rise) = (
                self.t("insp.txt_anim_none"),
                self.t("insp.txt_anim_fade"),
                self.t("insp.txt_anim_pop"),
                self.t("insp.txt_anim_rise"),
            );
            let in_label = match style.in_anim {
                media::TextInAnim::None => anim_none,
                media::TextInAnim::Fade => anim_fade,
                media::TextInAnim::Pop => anim_pop,
                media::TextInAnim::Rise => anim_rise,
            };
            egui::ComboBox::from_id_salt("text-in-anim")
                .selected_text(in_label)
                .show_ui(ui, |ui| {
                    for (value, label) in [
                        (media::TextInAnim::None, anim_none),
                        (media::TextInAnim::Fade, anim_fade),
                        (media::TextInAnim::Pop, anim_pop),
                        (media::TextInAnim::Rise, anim_rise),
                    ] {
                        if ui.selectable_label(style.in_anim == value, label).clicked() {
                            style.in_anim = value;
                            changed = true;
                        }
                    }
                });
            ui.label(self.t("insp.txt_out_label"));
            egui::ComboBox::from_id_salt("text-out-anim")
                .selected_text(match style.out_anim {
                    media::TextOutAnim::None => anim_none,
                    media::TextOutAnim::Fade => anim_fade,
                })
                .show_ui(ui, |ui| {
                    for (value, label) in [
                        (media::TextOutAnim::None, anim_none),
                        (media::TextOutAnim::Fade, anim_fade),
                    ] {
                        if ui
                            .selectable_label(style.out_anim == value, label)
                            .clicked()
                        {
                            style.out_anim = value;
                            changed = true;
                        }
                    }
                });
        });
        if style.in_anim != media::TextInAnim::None || style.out_anim != media::TextOutAnim::None {
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Slider::new(&mut style.anim_duration, 0.1..=2.0)
                        .text(self.t("insp.txt_anim_duration")),
                )
                .changed()
            {
                changed = true;
            }
        }
        let mut depth = style.depth_layers as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut depth, 0.0..=12.0).text(self.t("insp.txt_depth_layers")),
            )
            .changed()
        {
            style.depth_layers = depth.round() as u32;
            changed = true;
        }
        if style.depth_layers > 0 {
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Slider::new(&mut style.depth_step, 0.0..=6.0)
                        .text(self.t("insp.txt_depth_step")),
                )
                .changed()
            {
                changed = true;
            }
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Slider::new(&mut style.depth_angle, 0.0..=360.0)
                        .text(self.t("insp.txt_depth_angle")),
                )
                .changed()
            {
                changed = true;
            }
        }
        if ui
            .add_enabled(
                !clip_locked,
                egui::Checkbox::new(&mut style.beat_sync, self.t("insp.txt_beat_sync")),
            )
            .changed()
        {
            changed = true;
        }
        if style.beat_sync {
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Slider::new(&mut style.beat_strength, 0.0..=0.6)
                        .text(self.t("insp.txt_beat_strength")),
                )
                .changed()
            {
                changed = true;
            }
            let clip_key = {
                let clip = &self.clips[index];
                (
                    clip.media_id,
                    (clip.source_in * 100.0).round() as i64,
                    (clip.duration * 100.0).round() as i64,
                    (clip.speed * 100.0).round() as i64,
                )
            };
            let cached_beats = self
                .beat_cache
                .lock()
                .ok()
                .and_then(|cache| cache.get(&clip_key).cloned());
            match cached_beats.as_ref() {
                Some(beats) => {
                    let tempo = media::beat_tempo_bpm(beats)
                        .map(|bpm| format!(" · ≈{bpm:.0} BPM"))
                        .unwrap_or_default();
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {}{tempo}",
                            self.t("insp.txt_beats_found_label"),
                            beats.len()
                        ))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                    );
                }
                None => {
                    ui.label(
                        egui::RichText::new(self.t("insp.txt_beats_not_analyzed"))
                            .size(12.0)
                            .color(theme::TEXT_SECONDARY),
                    );
                }
            }
            if !clip_locked && ui.button(self.t("insp.txt_find_beats")).clicked() {
                let beats = {
                    let clip = self.clips[index].clone();
                    self.clip_beats_for(&clip)
                };
                self.status = if beats.is_empty() {
                    self.t("insp.txt_beat_none_status").into()
                } else {
                    let tempo = media::beat_tempo_bpm(&beats)
                        .map(|bpm| format!(" · ≈{bpm:.0} BPM"))
                        .unwrap_or_default();
                    format!(
                        "{} {}{tempo}.",
                        self.t("insp.txt_beat_found_status_label"),
                        beats.len()
                    )
                };
            }
        }
        if changed {
            self.remember_edit_coalesced();
            self.clips[index].text_style = Some(style);
            self.seek_timeline();
        }
    }

    /// Кнопка выбора цвета текста (egui 0.31 работает прямо с u8[3]).
    fn text_rgb_button(&self, ui: &mut egui::Ui, value: &mut [u8; 3]) -> bool {
        egui::color_picker::color_edit_button_srgb(ui, value).changed()
    }

    fn clip_slider<F, G>(
        &mut self,
        index: usize,
        ui: &mut egui::Ui,
        label: &str,
        range: std::ops::RangeInclusive<f32>,
        get: F,
        set: G,
    ) where
        F: Fn(&Clip) -> f64,
        G: Fn(&mut Clip, f64),
    {
        let mut value = get(&self.clips[index]) as f32;
        let locked = self
            .clips
            .get(index)
            .is_some_and(|clip| self.track_locked(clip.track));
        if ui
            .add_enabled(!locked, egui::Slider::new(&mut value, range).text(label))
            .changed()
        {
            self.remember_edit_coalesced();
            set(&mut self.clips[index], value as f64);
            self.seek_timeline();
        }
    }

    /// Громкость клипа как дБ-фейдер (−60..+12 дБ): значение слайдера —
    /// децибелы, хранится линейный гейн; нижний край шкалы — точный ноль.
    fn clip_db_slider<F, G>(&mut self, index: usize, ui: &mut egui::Ui, label: &str, get: F, set: G)
    where
        F: Fn(&Clip) -> f64,
        G: Fn(&mut Clip, f64),
    {
        let mut db = media::gain_to_db(get(&self.clips[index])) as f32;
        let locked = self
            .clips
            .get(index)
            .is_some_and(|clip| self.track_locked(clip.track));
        if ui
            .add_enabled(
                !locked,
                egui::Slider::new(
                    &mut db,
                    media::DB_SLIDER_MIN as f32..=media::DB_SLIDER_MAX as f32,
                )
                .text(label),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            set(&mut self.clips[index], media::db_to_gain(db as f64));
            self.seek_timeline();
        }
    }

    fn draw_transition_section(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        let right_id = self
            .selected_transition
            .filter(|id| self.clips.iter().any(|clip| clip.id == *id))
            .or_else(|| {
                let selected = self.selected_clip?;
                (self
                    .clips
                    .iter()
                    .any(|clip| clip.id == selected && clip.transition().is_some())
                    || self.junction_right_ids().contains(&selected))
                .then_some(selected)
            })
            .or_else(|| {
                let selected = self.selected_clip?;
                let (selected_end, track) = self
                    .clips
                    .iter()
                    .find(|clip| clip.id == selected)
                    .map(|clip| (clip.end(), clip.track))?;
                self.clips
                    .iter()
                    .find(|clip| clip.track == track && (clip.start - selected_end).abs() <= 0.02)
                    .map(|clip| clip.id)
            });
        let Some(right_id) = right_id else {
            return;
        };
        let Some(right_clip) = self.clips.iter().find(|clip| clip.id == right_id).cloned() else {
            return;
        };
        let locked = self.track_locked(right_clip.track);
        ui.separator();
        ui.label(egui::RichText::new(self.t("insp.tr_title")).strong());
        let current = right_clip.transition();
        let mut kind = current
            .map(|t| t.kind)
            .unwrap_or(crate::media::TransitionKind::Crossfade);
        let mut duration = current.map(|t| t.duration).unwrap_or(0.5);
        ui.add_enabled_ui(!locked, |ui| {
            let mut apply_kind: Option<crate::media::TransitionKind> = None;
            egui::ComboBox::from_id_salt("transition-kind")
                .selected_text(kind.label_for(lang))
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for k in crate::media::TransitionKind::ALL {
                        if ui
                            .selectable_value(&mut kind, k, k.label_for(lang))
                            .clicked()
                        {
                            apply_kind = Some(k);
                        }
                    }
                });
            if let Some(k) = apply_kind {
                self.apply_transition_to_junction(right_id, k, duration, true);
                self.status =
                    self.transition_added_status(right_id, self.t("tl.transition_applied"));
                return;
            }
            if ui
                .add(egui::Slider::new(&mut duration, 0.1..=2.0).text(self.t("insp.tr_duration")))
                .changed()
            {
                self.remember_edit_coalesced();
                if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == right_id) {
                    clip.set_transition(Some(crate::media::ClipTransition { kind, duration }));
                }
                self.project_dirty = true;
                self.seek_timeline();
            }
            if let Some(eff) = self.eff_duration_for(right_id) {
                if (eff - duration).abs() > 0.001 {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {eff:.2} {}",
                            self.t("insp.tr_effective_label"),
                            self.t("tl.seconds_short")
                        ))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                    );
                }
            } else if current.is_some() {
                ui.label(
                    egui::RichText::new(self.t("insp.tr_no_handles"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
            }
            if current.is_some() && ui.button(self.t("tl.remove_transition")).clicked() {
                self.remove_transition_at(right_id, true);
                self.status = self.t("tl.transition_removed").into();
                return;
            }
            if !self.apply_all_confirm {
                if ui.button(self.t("insp.tr_apply_all")).clicked() {
                    self.apply_all_confirm = true;
                }
            } else {
                ui.label(self.t("insp.tr_apply_all_confirm"));
                ui.horizontal(|ui| {
                    if ui.button(self.t("insp.yes")).clicked() {
                        let count = self.apply_transition_to_all(kind, duration);
                        self.status = if count > 0 {
                            format!("{} {count}.", self.t("insp.tr_applied_all_label"))
                        } else {
                            self.t("insp.tr_no_junctions").into()
                        };
                    }
                    if ui.button(self.t("insp.no")).clicked() {
                        self.apply_all_confirm = false;
                    }
                });
            }
        });
        if locked {
            ui.label(
                egui::RichText::new(self.t("insp.tr_locked_note"))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
            );
        }
    }

    fn draw_transform_controls(&mut self, ui: &mut egui::Ui, index: usize, clip_locked: bool) {
        let mut scale = self.clips[index].scale as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut scale, 0.5..=2.0).text(self.t("insp.scale")),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].scale = scale as f64;
            self.seek_timeline();
        }
        {
            let local_time = (self.playhead - self.clips[index].start)
                .clamp(0.0, self.clips[index].duration.max(0.0));
            if self.clips[index]
                .transform_keys
                .iter()
                .any(|key| key.scale.is_some())
            {
                let effective = media::scale_at(&self.clips[index], local_time);
                ui.label(
                    egui::RichText::new(format!(
                        "{} ×{effective:.2}",
                        self.t("insp.keys_now_label")
                    ))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
            }
            if ui
                .add_enabled(!clip_locked, egui::Button::new(self.t("insp.key_scale")))
                .clicked()
            {
                self.remember_edit();
                let (key_x, key_y) = media::transform_position_at(&self.clips[index], local_time);
                let existing = self.clips[index]
                    .transform_keys
                    .iter()
                    .find(|key| (key.time - local_time).abs() < 0.01);
                let kept_opacity = existing.and_then(|key| key.opacity);
                let kept_rotation = existing.and_then(|key| key.rotation);
                let key = media::TransformKey {
                    time: local_time,
                    x: key_x,
                    y: key_y,
                    opacity: kept_opacity,
                    scale: Some(scale as f64),
                    rotation: kept_rotation,
                };
                media::upsert_transform_key(&mut self.clips[index].transform_keys, key);
                self.project_dirty = true;
                self.seek_timeline();
            }
        }
        let mut transform_x = self.clips[index].transform_x as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut transform_x, -100.0..=100.0).text(self.t("insp.offset_x")),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].transform_x = transform_x as f64;
            self.seek_timeline();
        }
        let mut transform_y = self.clips[index].transform_y as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut transform_y, -100.0..=100.0).text(self.t("insp.offset_y")),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].transform_y = transform_y as f64;
            self.seek_timeline();
        }
        // Ключевые кадры позиции (фаза 1): ключ ставится при текущем времени
        // playhead внутри клипа со значениями слайдеров X/Y; между ключами
        // позиция интерполируется линейно.
        let clip_local_time = (self.playhead - self.clips[index].start)
            .clamp(0.0, self.clips[index].duration.max(0.0));
        let has_keys = !self.clips[index].transform_keys.is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !clip_locked,
                    egui::Button::new(self.t("insp.key_position")).min_size(Vec2::new(0.0, 28.0)),
                )
                .clicked()
            {
                self.remember_edit();
                let existing = self.clips[index]
                    .transform_keys
                    .iter()
                    .find(|key| (key.time - clip_local_time).abs() < 0.01);
                let preserved_opacity = existing.and_then(|key| key.opacity);
                let preserved_scale = existing.and_then(|key| key.scale);
                let preserved_rotation = existing.and_then(|key| key.rotation);
                let key = media::TransformKey {
                    time: clip_local_time,
                    x: self.clips[index].transform_x,
                    y: self.clips[index].transform_y,
                    opacity: preserved_opacity,
                    scale: preserved_scale,
                    rotation: preserved_rotation,
                };
                media::upsert_transform_key(&mut self.clips[index].transform_keys, key);
                self.project_dirty = true;
                self.seek_timeline();
            }
            if has_keys {
                let (now_x, now_y) =
                    media::transform_position_at(&self.clips[index], clip_local_time);
                ui.label(format!(
                    "{} X {now_x:.0} · Y {now_y:.0}",
                    self.t("insp.now_position_label")
                ));
            }
        });
        if has_keys {
            let keys_snapshot: Vec<(usize, f64, f64, f64, Option<f64>, Option<f64>, Option<f64>)> =
                self.clips[index]
                    .transform_keys
                    .iter()
                    .enumerate()
                    .map(|(i, key)| {
                        (
                            i,
                            key.time,
                            key.x,
                            key.y,
                            key.opacity,
                            key.scale,
                            key.rotation,
                        )
                    })
                    .collect();
            for (key_index, key_time, key_x, key_y, key_opacity, key_scale, key_rotation) in
                keys_snapshot
            {
                ui.horizontal(|ui| {
                    let mut suffix = String::new();
                    if let Some(value) = key_opacity {
                        suffix.push_str(&format!(
                            " · {} {}%",
                            self.t("insp.key_opacity_suffix"),
                            (value.clamp(0.0, 1.0) * 100.0).round() as i64
                        ));
                    }
                    if let Some(value) = key_scale {
                        suffix.push_str(&format!(
                            " · {} ×{value:.2}",
                            self.t("insp.key_scale_suffix")
                        ));
                    }
                    if let Some(value) = key_rotation {
                        suffix.push_str(&format!(
                            " · {} {value:.0}°",
                            self.t("insp.key_rotation_suffix")
                        ));
                    }
                    ui.label(format!(
                        "{} {key_time:.2}{}: X {key_x:.0} · Y {key_y:.0}{suffix}",
                        self.t("insp.key_label"),
                        self.t("tl.seconds_short")
                    ));
                    if ui
                        .add_enabled(
                            !clip_locked,
                            egui::Button::new(icons::X).min_size(Vec2::new(28.0, 28.0)),
                        )
                        .clicked()
                    {
                        self.remember_edit();
                        media::remove_transform_key(
                            &mut self.clips[index].transform_keys,
                            key_index,
                        );
                        self.project_dirty = true;
                        self.seek_timeline();
                    }
                });
            }
            ui.label(
                egui::RichText::new(self.t("insp.keys_hint"))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
            );
        }
        let mut rotation = self.clips[index].rotation as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut rotation, -180.0..=180.0).text(self.t("insp.rotation")),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].rotation = rotation as f64;
            self.seek_timeline();
        }
        {
            let local_time = (self.playhead - self.clips[index].start)
                .clamp(0.0, self.clips[index].duration.max(0.0));
            if self.clips[index]
                .transform_keys
                .iter()
                .any(|key| key.rotation.is_some())
            {
                let effective = media::rotation_at(&self.clips[index], local_time);
                ui.label(
                    egui::RichText::new(format!(
                        "{} {effective:.0}°",
                        self.t("insp.keys_now_label")
                    ))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
            }
            if ui
                .add_enabled(!clip_locked, egui::Button::new(self.t("insp.key_rotation")))
                .clicked()
            {
                self.remember_edit();
                let (key_x, key_y) = media::transform_position_at(&self.clips[index], local_time);
                let existing = self.clips[index]
                    .transform_keys
                    .iter()
                    .find(|key| (key.time - local_time).abs() < 0.01);
                let kept_opacity = existing.and_then(|key| key.opacity);
                let kept_scale = existing.and_then(|key| key.scale);
                let key = media::TransformKey {
                    time: local_time,
                    x: key_x,
                    y: key_y,
                    opacity: kept_opacity,
                    scale: kept_scale,
                    rotation: Some(rotation as f64),
                };
                media::upsert_transform_key(&mut self.clips[index].transform_keys, key);
                self.project_dirty = true;
                self.seek_timeline();
            }
        }
    }

    fn draw_effect_controls(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        clip_id: u64,
        clip_locked: bool,
    ) {
        let lang = self.lang();
        let original_effect = self.clips[index].effect;
        let mut selected_effect = original_effect;
        if clip_locked {
            ui.label(format!(
                "{} {} ({})",
                self.t("insp.fx_locked_label"),
                original_effect.label_for(lang),
                self.t("insp.track_locked_short")
            ));
        } else {
            egui::ComboBox::from_id_salt(("clip_effect_preset", clip_id))
                .selected_text(selected_effect.label_for(lang))
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for effect in [
                        media::EffectPreset::None,
                        media::EffectPreset::Monochrome,
                        media::EffectPreset::WarmFilm,
                        media::EffectPreset::CoolTone,
                        media::EffectPreset::Vintage,
                        media::EffectPreset::Sharpen,
                        media::EffectPreset::SoftFocus,
                    ] {
                        ui.selectable_value(&mut selected_effect, effect, effect.label_for(lang));
                    }
                });
        }
        if selected_effect != original_effect {
            self.remember_edit_coalesced();
            self.clips[index].effect = selected_effect;
            self.seek_timeline();
        }
        let mut intensity = self.clips[index].effect_intensity as f32;
        if ui
            .add_enabled(
                !clip_locked && selected_effect != media::EffectPreset::None,
                egui::Slider::new(&mut intensity, 0.0..=1.0).text(self.t("media.effect_strength")),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].effect_intensity = intensity as f64;
            self.seek_timeline();
        }
        ui.label(
            egui::RichText::new(self.t("insp.fx_note"))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
        ui.separator();
    }

    /// Слои поверх V1–V3 в инспекторе клипа (страница «Монтаж»):
    /// непрозрачность слоя; преобразование и эффекты — выше в инспекторе.
    /// Композитинг проходит через предпросмотр и экспорт.
    fn draw_layer_composite_controls(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        _clip_id: u64,
        clip_locked: bool,
    ) {
        let (asset_name, track, has_video) = {
            let clip = &self.clips[index];
            let asset = self.media.iter().find(|asset| asset.id == clip.media_id);
            (
                asset
                    .map(|asset| asset.name())
                    .unwrap_or_else(|| self.t("insp.source_not_found").to_string()),
                clip.track,
                asset.is_some_and(|asset| asset.has_video),
            )
        };
        ui.label(
            egui::RichText::new(format!(
                "{} · {}",
                asset_name,
                track_label(track, self.video_tracks)
            ))
            .strong(),
        );
        ui.label(
            egui::RichText::new(self.t("insp.layers_note"))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new(self.t("insp.layer_opacity")).strong())
            .default_open(true)
            .show(ui, |ui| {
                let mut opacity = self.clips[index].opacity as f32;
                if ui
                    .add_enabled(
                        has_video && !clip_locked,
                        egui::Slider::new(&mut opacity, 0.0..=1.0).text(self.t("insp.opacity")),
                    )
                    .changed()
                {
                    self.remember_edit_coalesced();
                    self.clips[index].opacity = opacity as f64;
                    self.seek_timeline();
                }
                if has_video {
                    let local_time = (self.playhead - self.clips[index].start)
                        .clamp(0.0, self.clips[index].duration.max(0.0));
                    if self.clips[index]
                        .transform_keys
                        .iter()
                        .any(|key| key.opacity.is_some())
                    {
                        let effective = media::opacity_at(&self.clips[index], local_time);
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {}%",
                                self.t("insp.keys_now_label"),
                                (effective * 100.0).round() as u32
                            ))
                            .size(12.0)
                            .color(theme::TEXT_SECONDARY),
                        );
                    }
                    if ui
                        .add_enabled(!clip_locked, egui::Button::new(self.t("insp.key_opacity")))
                        .clicked()
                    {
                        self.remember_edit();
                        let (key_x, key_y) =
                            media::transform_position_at(&self.clips[index], local_time);
                        let existing = self.clips[index]
                            .transform_keys
                            .iter()
                            .find(|key| (key.time - local_time).abs() < 0.01);
                        let kept_scale = existing.and_then(|key| key.scale);
                        let kept_rotation = existing.and_then(|key| key.rotation);
                        let key = media::TransformKey {
                            time: local_time,
                            x: key_x,
                            y: key_y,
                            opacity: Some(opacity as f64),
                            scale: kept_scale,
                            rotation: kept_rotation,
                        };
                        media::upsert_transform_key(&mut self.clips[index].transform_keys, key);
                        self.project_dirty = true;
                        self.seek_timeline();
                    }
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {}%",
                            self.t("insp.now_label"),
                            (self.clips[index].opacity * 100.0).round() as u32
                        ))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                    );
                    if self.clips[index].opacity < 0.999
                        && ui
                            .add_enabled(
                                !clip_locked,
                                egui::Button::new(self.t("insp.opacity_100")),
                            )
                            .clicked()
                    {
                        self.remember_edit();
                        self.clips[index].opacity = 1.0;
                        self.seek_timeline();
                    }
                } else {
                    ui.label(
                        egui::RichText::new(self.t("insp.opacity_video_only"))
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

    fn draw_color_workspace_ui(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        clip_id: u64,
        clip_locked: bool,
    ) {
        let (asset_name, track) = {
            let clip = &self.clips[index];
            let name = self
                .media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .map(|asset| asset.name())
                .unwrap_or_else(|| self.t("insp.source_not_found").to_string());
            (name, clip.track)
        };
        ui.label(
            egui::RichText::new(format!(
                "{} · {}",
                asset_name,
                track_label(track, self.video_tracks)
            ))
            .strong(),
        );
        ui.label(
            egui::RichText::new(self.t("col.intro"))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        let lang = self.lang();
        draw_frame_scopes(
            ui,
            self.timeline_rgba.as_deref(),
            &mut self.waveform_parade,
            lang,
        );
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new(self.t("col.curves")).strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(self.t("col.curves_hint"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
                for (name, which, color) in [
                    (self.t("col.curve_master"), 0u8, Color32::WHITE),
                    (self.t("col.curve_red"), 1u8, Color32::from_rgb(255, 90, 90)),
                    (
                        self.t("col.curve_green"),
                        2u8,
                        Color32::from_rgb(110, 220, 120),
                    ),
                    (
                        self.t("col.curve_blue"),
                        3u8,
                        Color32::from_rgb(100, 140, 255),
                    ),
                ] {
                    let mut working = self.clips[index]
                        .curves
                        .as_ref()
                        .map(|curves| match which {
                            0 => curves.master.clone(),
                            1 => curves.r.clone(),
                            2 => curves.g.clone(),
                            _ => curves.b.clone(),
                        })
                        .unwrap_or_else(|| vec![(0.0, 0.0), (1.0, 1.0)]);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(name).strong());
                        if working != vec![(0.0, 0.0), (1.0, 1.0)]
                            && ui
                                .add_enabled(!clip_locked, egui::Button::new(self.t("col.reset")))
                                .clicked()
                        {
                            self.remember_edit();
                            let curves = self.clips[index]
                                .curves
                                .get_or_insert_with(media::ColorCurves::default);
                            match which {
                                0 => curves.master = vec![(0.0, 0.0), (1.0, 1.0)],
                                1 => curves.r = vec![(0.0, 0.0), (1.0, 1.0)],
                                2 => curves.g = vec![(0.0, 0.0), (1.0, 1.0)],
                                _ => curves.b = vec![(0.0, 0.0), (1.0, 1.0)],
                            }
                            self.seek_timeline();
                        }
                    });
                    let changed = draw_curve_plot(ui, &mut working, color, !clip_locked);
                    if changed {
                        self.remember_edit_coalesced();
                        let curves = self.clips[index]
                            .curves
                            .get_or_insert_with(media::ColorCurves::default);
                        match which {
                            0 => curves.master = working,
                            1 => curves.r = working,
                            2 => curves.g = working,
                            _ => curves.b = working,
                        }
                        self.seek_timeline();
                    }
                }
            });
        egui::CollapsingHeader::new(egui::RichText::new(self.t("col.lut_title")).strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(self.t("col.lut_hint"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
                let current_lut = self.clips[index].lut.clone();
                match &current_lut {
                    Some(lut) => {
                        let file_name = std::path::Path::new(&lut.path)
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| lut.path.clone());
                        ui.label(format!("{} {file_name}", self.t("col.lut_file_label")));
                        if !lut.title.is_empty() {
                            ui.label(format!("{} {}", self.t("col.lut_name_label"), lut.title));
                        }
                        ui.label(format!("{} {}³", self.t("col.lut_size_label"), lut.size));
                        ui.horizontal(|ui| {
                            ui.label(self.t("col.interp_label"));
                            for (label, value) in [
                                (self.t("col.interp_nearest"), media::LutInterp::Nearest),
                                (self.t("col.interp_trilinear"), media::LutInterp::Trilinear),
                                (self.t("col.interp_tetra"), media::LutInterp::Tetrahedral),
                            ] {
                                let selected = lut.interp == value;
                                if ui
                                    .add_enabled(
                                        !clip_locked,
                                        egui::Button::new(label).selected(selected),
                                    )
                                    .clicked()
                                    && !selected
                                {
                                    self.remember_edit();
                                    if let Some(current) = &mut self.clips[index].lut {
                                        current.interp = value;
                                    }
                                    self.seek_timeline();
                                }
                            }
                        });
                        self.clip_slider(
                            index,
                            ui,
                            self.t("col.lut_strength"),
                            0.0..=1.0,
                            |clip| clip.lut.as_ref().map(|lut| lut.strength).unwrap_or(1.0),
                            |clip, value| {
                                if let Some(lut) = &mut clip.lut {
                                    lut.strength = value;
                                }
                            },
                        );
                        if !std::path::Path::new(&lut.path).is_file() {
                            ui.label(
                                egui::RichText::new(self.t("col.lut_missing"))
                                    .color(egui::Color32::from_rgb(230, 170, 60)),
                            );
                        }
                        if ui
                            .add_enabled(!clip_locked, egui::Button::new(self.t("col.lut_reset")))
                            .clicked()
                        {
                            self.remember_edit();
                            self.clips[index].lut = None;
                            self.seek_timeline();
                        }
                    }
                    None => {
                        ui.label(self.t("col.lut_none"));
                    }
                }
                if ui
                    .add_enabled(!clip_locked, egui::Button::new(self.t("col.lut_choose")))
                    .clicked()
                {
                    let picked = rfd::FileDialog::new()
                        .add_filter(self.t("col.lut_title"), &["cube"])
                        .pick_file();
                    if let Some(path) = picked {
                        let parsed = std::fs::read_to_string(&path)
                            .map_err(|error| {
                                format!("{} {error}", self.t("col.lut_read_error_label"))
                            })
                            .and_then(|text| media::parse_cube_lut(&text));
                        match parsed {
                            Ok((size, title)) => {
                                self.remember_edit();
                                self.clips[index].lut = Some(media::ClipLut {
                                    path: path.to_string_lossy().into_owned(),
                                    title,
                                    size,
                                    interp: media::LutInterp::Trilinear,
                                    strength: 1.0,
                                });
                                self.seek_timeline();
                            }
                            Err(error) => self.status = format!("LUT: {error}"),
                        }
                    }
                }
            });
        egui::CollapsingHeader::new(egui::RichText::new(self.t("col.correction")).strong())
            .default_open(true)
            .show(ui, |ui| {
                self.clip_slider(
                    index,
                    ui,
                    self.t("col.brightness"),
                    -1.0..=1.0,
                    |clip| clip.brightness,
                    |clip, v| clip.brightness = v,
                );
                self.clip_slider(
                    index,
                    ui,
                    self.t("col.contrast"),
                    0.0..=3.0,
                    |clip| clip.contrast,
                    |clip, v| clip.contrast = v,
                );
                self.clip_slider(
                    index,
                    ui,
                    self.t("col.saturation"),
                    0.0..=3.0,
                    |clip| clip.saturation,
                    |clip, v| clip.saturation = v,
                );
            });
        egui::CollapsingHeader::new(egui::RichText::new(self.t("col.toning")).strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let mut lift = self.clips[index].lift;
                    if !clip_locked && color_wheel_widget(ui, "Lift", &mut lift) {
                        self.remember_edit_coalesced();
                        self.clips[index].lift = lift;
                        self.seek_timeline();
                    }
                    let mut gamma = self.clips[index].gamma;
                    if !clip_locked && color_wheel_widget(ui, "Gamma", &mut gamma) {
                        self.remember_edit_coalesced();
                        self.clips[index].gamma = gamma;
                        self.seek_timeline();
                    }
                    let mut gain = self.clips[index].gain;
                    if !clip_locked && color_wheel_widget(ui, "Gain", &mut gain) {
                        self.remember_edit_coalesced();
                        self.clips[index].gain = gain;
                        self.seek_timeline();
                    }
                });
                ui.label(
                    egui::RichText::new(self.t("col.wheel_hint"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
            });
        egui::CollapsingHeader::new(egui::RichText::new(self.t("col.effect")).strong())
            .default_open(true)
            .show(ui, |ui| {
                self.draw_effect_controls(ui, index, clip_id, clip_locked);
            });
        ui.separator();
        let neutral = clip_grade_is_neutral(&self.clips[index]);
        if ui
            .add_enabled(
                !clip_locked && !neutral,
                egui::Button::new("Сбросить коррекцию клипа"),
            )
            .clicked()
        {
            self.remember_edit();
            reset_clip_grade(&mut self.clips[index]);
            self.seek_timeline();
        }
        if neutral {
            ui.label(
                egui::RichText::new("Коррекция нейтральна: картинка клипа не изменена.")
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
            );
        }
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
    }

    /// Живой стерео-метр мастера: пики снимаются из cpal-колбэка
    /// аудио-движка (сигнал после микса и лимитера), затухание —
    /// собственная (UI держит пик и отпускает его к нулю).
    fn draw_master_meter(&mut self, ui: &mut egui::Ui) {
        let running = self.audio_engine.is_running();
        let (raw_l, raw_r) = self.audio_engine.output_levels();
        let dt = ui
            .ctx()
            .input(|input| input.predicted_dt)
            .clamp(0.001, 0.25) as f64;
        self.meter_peak_l.update(dt, raw_l);
        self.meter_peak_r.update(dt, raw_r);
        if running {
            ui.ctx().request_repaint();
        }
        ui.label(egui::RichText::new(self.t("sound.master_level")).strong());
        let painter = ui.painter().clone();
        let mut scale_rect: Option<Rect> = None;
        for (caption, meter) in [("L", self.meter_peak_l), ("R", self.meter_peak_r)] {
            let peak = meter.level();
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(caption)
                        .size(11.0)
                        .color(theme::TEXT_SECONDARY),
                );
                let width = (ui.available_width() - 22.0).max(60.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 12.0), Sense::hover());
                scale_rect = Some(rect);
                painter.rect_filled(rect, 2.0, theme::BG_RAISED);
                let fill = meter_frac(peak);
                if fill > 0.0 {
                    let db = 20.0 * peak.max(1e-6).log10();
                    let color = if db > -3.0 {
                        Color32::from_rgb(220, 70, 60)
                    } else if db > -12.0 {
                        Color32::from_rgb(232, 200, 64)
                    } else {
                        Color32::from_rgb(64, 180, 90)
                    };
                    let filled = Rect::from_min_max(
                        rect.min,
                        Pos2::new(rect.min.x + rect.width() * fill, rect.max.y),
                    );
                    painter.rect_filled(filled, 2.0, color);
                }
                let hold_fill = meter_frac(meter.hold());
                if hold_fill > 0.0 {
                    let hold_x = rect.min.x + rect.width() * hold_fill;
                    painter.line_segment(
                        [Pos2::new(hold_x, rect.min.y), Pos2::new(hold_x, rect.max.y)],
                        Stroke::new(2.0, Color32::WHITE),
                    );
                }
            });
        }
        if let Some(rect) = scale_rect {
            for tick_db in [-60, -48, -36, -24, -12, -6, -3, 0] {
                let x = rect.min.x + rect.width() * ((tick_db + 60) as f32 / 60.0);
                painter.text(
                    Pos2::new(x, rect.max.y + 2.0),
                    Align2::CENTER_TOP,
                    tick_db.to_string(),
                    FontId::proportional(9.0),
                    theme::TEXT_SECONDARY,
                );
            }
        }
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(format!(
                "{} L {}  ·  R {}",
                self.t("sound.peak_label"),
                media::format_db(self.meter_peak_l.hold() as f64),
                media::format_db(self.meter_peak_r.hold() as f64)
            ))
            .size(12.0)
            .color(theme::TEXT_SECONDARY),
        );
        if !running {
            ui.label(
                egui::RichText::new(self.t("sound.meter_hint"))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
            );
        }
        ui.add_space(6.0);
    }

    /// Страница «Звук»: микшер дорожек. Громкость
    /// дорожки и мастер умножаются на громкость клипа в предпросмотре
    /// и экспорте; все фейдеры — в децибелах (−60..+12 дБ, двойной клик
    /// по подписи — сброс на 0 дБ); mute/solo/lock — те же
    /// TrackControl, что у заголовков дорожек таймлайна. Живой метр
    /// мастера берёт пики из аудио-движка, фиктивных индикаторов нет.
    fn draw_sound_workspace_ui(&mut self, ui: &mut egui::Ui, selected: Option<usize>) {
        self.draw_master_meter(ui);
        ui.label(egui::RichText::new(self.t("sound.mixer")).strong());
        ui.label(
            egui::RichText::new(self.t("sound.mixer_hint"))
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new(self.t("sound.master")).strong())
            .default_open(true)
            .show(ui, |ui| {
                let mut master_db = media::gain_to_db(self.master_volume) as f32;
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 104.0).max(80.0);
                    if ui
                        .add_sized(
                            [width, 18.0],
                            egui::Slider::new(
                                &mut master_db,
                                media::DB_SLIDER_MIN as f32..=media::DB_SLIDER_MAX as f32,
                            )
                            .text(self.t("sound.master_db")),
                        )
                        .changed()
                    {
                        self.remember_edit_coalesced();
                        self.master_volume = media::db_to_gain(master_db as f64);
                    }
                    let readout = ui
                        .add(
                            egui::Label::new(
                                egui::RichText::new(media::format_gain_db(self.master_volume))
                                    .size(12.0)
                                    .color(theme::TEXT_SECONDARY),
                            )
                            .sense(Sense::click()),
                        )
                        .on_hover_text(self.t("sound.reset_0db_hover"));
                    if readout.double_clicked() {
                        self.remember_edit();
                        self.master_volume = 1.0;
                    }
                });
                if (self.master_volume - 1.0).abs() > f64::EPSILON
                    && ui.button(self.t("sound.master_0db")).clicked()
                {
                    self.remember_edit();
                    self.master_volume = 1.0;
                }
            });
        let total_tracks = self.video_tracks + self.audio_tracks;
        self.tracks =
            media::normalize_track_controls(std::mem::take(&mut self.tracks), total_tracks);
        egui::CollapsingHeader::new(egui::RichText::new(self.t("sound.tracks")).strong())
            .default_open(true)
            .show(ui, |ui| {
                let track_peaks: std::collections::HashMap<i32, (f32, f32)> = self
                    .audio_engine
                    .track_levels()
                    .into_iter()
                    .map(|(track, left, right)| (track, (left, right)))
                    .collect();
                for track in 0..total_tracks {
                    let control = self.tracks[track];
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(track_label(track, self.video_tracks)).strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let lock_fill = if control.locked {
                                Color32::from_rgb(170, 100, 40)
                            } else {
                                theme::BG_RAISED
                            };
                            if ui
                                .add(
                                    egui::Button::new("L")
                                        .fill(lock_fill)
                                        .min_size(Vec2::new(28.0, 28.0)),
                                )
                                .on_hover_text(self.t("sound.lock_hover"))
                                .clicked()
                            {
                                self.remember_edit();
                                self.tracks[track].locked = !self.tracks[track].locked;
                            }
                            let solo_fill = if control.solo {
                                Color32::from_rgb(170, 60, 50)
                            } else {
                                theme::BG_RAISED
                            };
                            if ui
                                .add(
                                    egui::Button::new("S")
                                        .fill(solo_fill)
                                        .min_size(Vec2::new(28.0, 28.0)),
                                )
                                .on_hover_text(self.t("sound.solo_hover"))
                                .clicked()
                            {
                                self.remember_edit();
                                self.tracks[track].solo = !self.tracks[track].solo;
                            }
                            let mute_fill = if control.muted {
                                Color32::from_rgb(170, 60, 50)
                            } else {
                                theme::BG_RAISED
                            };
                            if ui
                                .add(
                                    egui::Button::new("M")
                                        .fill(mute_fill)
                                        .min_size(Vec2::new(28.0, 28.0)),
                                )
                                .on_hover_text(self.t("sound.mute_hover"))
                                .clicked()
                            {
                                self.remember_edit();
                                self.tracks[track].muted = !self.tracks[track].muted;
                            }
                        });
                    });
                    // Индивидуальный метр дорожки (отвод движка):
                    // две тонкие полосы L/R с белой меткой удержания пика.
                    {
                        let dt = ui
                            .ctx()
                            .input(|input| input.predicted_dt)
                            .clamp(0.001, 0.25) as f64;
                        let (raw_l, raw_r) = track_peaks
                            .get(&(track as i32))
                            .copied()
                            .unwrap_or((0.0, 0.0));
                        let meters = self.track_meters.entry(track as i32).or_default();
                        meters.0.update(dt, raw_l);
                        meters.1.update(dt, raw_r);
                        let painter = ui.painter().clone();
                        for meter in [meters.0, meters.1] {
                            let width = ui.available_width().max(60.0);
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(width, 5.0), Sense::hover());
                            painter.rect_filled(rect, 1.0, theme::BG_RAISED);
                            let fill = meter_frac(meter.level());
                            if fill > 0.0 {
                                let db = 20.0 * meter.level().max(1e-6).log10();
                                let color = if db > -3.0 {
                                    Color32::from_rgb(220, 70, 60)
                                } else if db > -12.0 {
                                    Color32::from_rgb(232, 200, 64)
                                } else {
                                    Color32::from_rgb(64, 180, 90)
                                };
                                painter.rect_filled(
                                    Rect::from_min_max(
                                        rect.min,
                                        Pos2::new(rect.min.x + rect.width() * fill, rect.max.y),
                                    ),
                                    1.0,
                                    color,
                                );
                            }
                            let hold_fill = meter_frac(meter.hold());
                            if hold_fill > 0.0 {
                                let hold_x = rect.min.x + rect.width() * hold_fill;
                                painter.line_segment(
                                    [Pos2::new(hold_x, rect.min.y), Pos2::new(hold_x, rect.max.y)],
                                    Stroke::new(1.5, Color32::WHITE),
                                );
                            }
                        }
                    }
                    let mut volume_db = media::gain_to_db(control.volume) as f32;
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 104.0).max(80.0);
                        if ui
                            .add_sized(
                                [width, 18.0],
                                egui::Slider::new(
                                    &mut volume_db,
                                    media::DB_SLIDER_MIN as f32..=media::DB_SLIDER_MAX as f32,
                                )
                                .text(self.t("sound.volume_db")),
                            )
                            .changed()
                        {
                            self.remember_edit_coalesced();
                            self.tracks[track].volume = media::db_to_gain(volume_db as f64);
                        }
                        let readout = ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(media::format_gain_db(
                                        self.tracks[track].volume,
                                    ))
                                    .size(12.0)
                                    .color(theme::TEXT_SECONDARY),
                                )
                                .sense(Sense::click()),
                            )
                            .on_hover_text(self.t("sound.reset_0db_hover"));
                        if readout.double_clicked() {
                            self.remember_edit();
                            self.tracks[track].volume = 1.0;
                        }
                    });
                    let mut pan = control.pan as f32;
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 72.0).max(80.0);
                        if ui
                            .add_sized(
                                [width, 18.0],
                                egui::Slider::new(&mut pan, -1.0..=1.0).text(self.t("sound.pan")),
                            )
                            .changed()
                        {
                            self.remember_edit_coalesced();
                            self.tracks[track].pan = pan as f64;
                        }
                        let readout = ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(media::format_pan(self.tracks[track].pan))
                                        .size(12.0)
                                        .color(theme::TEXT_SECONDARY),
                                )
                                .sense(Sense::click()),
                            )
                            .on_hover_text(self.t("sound.pan_center_hover"));
                        if readout.double_clicked() {
                            self.remember_edit();
                            self.tracks[track].pan = 0.0;
                        }
                    });
                    ui.separator();
                }
            });
        egui::CollapsingHeader::new(egui::RichText::new(self.t("sound.selected_clip")).strong())
            .default_open(true)
            .show(ui, |ui| {
                let Some(index) = selected else {
                    ui.label(
                        egui::RichText::new(self.t("sound.select_clip_hint"))
                            .size(12.0)
                            .color(theme::TEXT_SECONDARY),
                    );
                    return;
                };
                self.clip_db_slider(
                    index,
                    ui,
                    self.t("sound.clip_volume_db"),
                    |clip| clip.volume,
                    |clip, v| clip.volume = v,
                );
                let clip = &self.clips[index];
                let track_volume = media::control_for(&self.tracks, clip.track).volume;
                let effective = media::audible_volume(clip, &self.tracks, self.master_volume);
                ui.label(
                    egui::RichText::new(format!(
                        "{} {} {} × {} {} × {} {} = {}",
                        self.t("sound.total_label"),
                        self.t("sound.clip_label"),
                        media::format_gain_db(clip.volume),
                        self.t("sound.track_label"),
                        media::format_gain_db(track_volume),
                        self.t("sound.master_label"),
                        media::format_gain_db(self.master_volume),
                        media::format_gain_db(effective),
                    ))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
            });
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
    }
}
