use std::process::{Command, Output};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Instant;

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use eframe::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Media,
    Cut,
    Edit,
    Color,
    Audio,
    Deliver,
}

impl Page {
    const ALL: [(Self, &'static str); 6] = [
        (Self::Media, "MEDIA"),
        (Self::Cut, "CUT"),
        (Self::Edit, "EDIT"),
        (Self::Color, "COLOR"),
        (Self::Audio, "AUDIO"),
        (Self::Deliver, "DELIVER"),
    ];
}

#[derive(Clone)]
struct Clip {
    name: String,
    track: usize,
    start: f32,
    duration: f32,
    color: Color32,
}

struct KadrixApp {
    status: String,
    updating: bool,
    result_tx: Sender<Result<String, String>>,
    result_rx: Receiver<Result<String, String>>,
    page: Page,
    clips: Vec<Clip>,
    selected_clip: Option<usize>,
    undo_stack: Vec<Vec<Clip>>,
    redo_stack: Vec<Vec<Clip>>,
    playing: bool,
    playback_rate: f32,
    last_tick: Instant,
    playhead: f32,
    mark_in: Option<f32>,
    mark_out: Option<f32>,
    zoom: f32,
    lift: [f32; 2],
    gamma: [f32; 2],
    gain: [f32; 2],
    render_preset: usize,
    render_started: bool,
    lock_aspect: bool,
    reverse: bool,
    audio_mute: [bool; 2],
    audio_solo: [bool; 2],
    audio_volume: f32,
    audio_pan: f32,
    render_quality: f32,
}

impl Default for KadrixApp {
    fn default() -> Self {
        let (result_tx, result_rx) = mpsc::channel();
        let clips = vec![
            Clip { name: "mountain_dawn_4k.mov".into(), track: 0, start: 0.0, duration: 12.5, color: Color32::from_rgb(48, 119, 161) },
            Clip { name: "city_walk_broll.mp4".into(), track: 0, start: 13.0, duration: 10.0, color: Color32::from_rgb(70, 126, 113) },
            Clip { name: "interview_A_cam.mov".into(), track: 0, start: 25.0, duration: 18.0, color: Color32::from_rgb(127, 94, 81) },
            Clip { name: "wide_establishing.mov".into(), track: 0, start: 46.0, duration: 14.0, color: Color32::from_rgb(103, 88, 147) },
            Clip { name: "music_theme.wav".into(), track: 2, start: 0.0, duration: 58.0, color: Color32::from_rgb(128, 94, 47) },
            Clip { name: "room_tone.wav".into(), track: 1, start: 24.0, duration: 30.0, color: Color32::from_rgb(89, 101, 119) },
        ];
        Self {
            status: "Проект без названия · 24 fps".to_owned(),
            updating: false,
            result_tx,
            result_rx,
            page: Page::Edit,
            clips,
            selected_clip: Some(0),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            playing: false,
            playback_rate: 1.0,
            last_tick: Instant::now(),
            playhead: 3.2,
            mark_in: None,
            mark_out: None,
            zoom: 1.0,
            lift: [0.0, 0.0],
            gamma: [0.0, 0.0],
            gain: [0.0, 0.0],
            render_preset: 0,
            render_started: false,
            lock_aspect: true,
            reverse: false,
            audio_mute: [false; 2],
            audio_solo: [false; 2],
            audio_volume: 0.82,
            audio_pan: 0.0,
            render_quality: 75.0,
        }
    }
}

impl eframe::App for KadrixApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Ok(result) = self.result_rx.try_recv() {
            self.updating = false;
            self.status = match result {
                Ok(message) => message,
                Err(error) => format!("Ошибка обновления: {error}"),
            };
        }

        self.handle_shortcuts(ctx);
        self.advance_playhead();
        self.draw_toolbar(ctx);
        self.draw_page_tabs(ctx);
        self.draw_media_panel(ctx);
        self.draw_inspector(ctx);
        self.draw_editing_workspace(ctx);

        if self.updating {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        } else if self.playing {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }
}

impl KadrixApp {
    fn draw_toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("main_toolbar").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("K").size(22.0).strong().color(Color32::from_rgb(71, 173, 158)));
                ui.label(egui::RichText::new("KADRIX").size(15.0).strong());
                ui.label(egui::RichText::new("STUDIO").size(11.0).color(Color32::from_gray(145)));
                ui.separator();
                ui.label(egui::RichText::new("NORTHBOUND · v01").color(Color32::from_gray(180)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let refresh = ui.add_enabled(!self.updating, egui::Button::new("🔄 Обновить"));
                    if refresh.clicked() {
                        self.start_update(ctx);
                    }
                    let save = ui.button("Сохранить  ·  Ctrl+S");
                    if save.clicked() {
                        self.status = "Сохранение проекта пока не подключено — файл не записан.".into();
                    }
                    if self.updating {
                        ui.spinner();
                    }
                    ui.label(egui::RichText::new("●  UI READY").color(Color32::from_rgb(94, 190, 147)));
                });
            });
            ui.add_space(3.0);
        });
    }

    fn draw_page_tabs(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("workspaces").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_centered(|ui| {
                for (page, label) in Page::ALL {
                    let selected = self.page == page;
                    let mut button = egui::Button::new(egui::RichText::new(label).size(12.0).strong());
                    if selected {
                        button = button.fill(Color32::from_rgb(39, 67, 67)).stroke(Stroke::new(1.0, Color32::from_rgb(72, 167, 151)));
                    }
                    if ui.add_sized([94.0, 34.0], button).clicked() {
                        self.page = page;
                        self.status = format!("Рабочая область: {label}");
                    }
                }
            });
            ui.add_space(4.0);
        });
    }

    fn draw_media_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("media_pool")
            .resizable(true)
            .default_width(208.0)
            .width_range(170.0..=300.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Медиатека");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("＋ Импорт").clicked() {
                            self.status = "Импорт файлов появится вместе с медиадвижком.".into();
                        }
                    });
                });
                ui.label(egui::RichText::new("MASTER BIN  /  6 ЭЛЕМЕНТОВ").size(10.0).color(Color32::from_gray(140)));
                ui.separator();
                for (index, name) in [
                    "mountain_dawn_4k.mov",
                    "city_walk_broll.mp4",
                    "interview_A_cam.mov",
                    "wide_establishing.mov",
                    "music_theme.wav",
                    "room_tone.wav",
                ].iter().enumerate() {
                    let selected = self.selected_clip == Some(index);
                    let response = ui.selectable_label(selected, format!("▰  {name}"));
                    if response.clicked() {
                        self.selected_clip = Some(index.min(self.clips.len().saturating_sub(1)));
                        self.status = format!("Выбран источник: {name}");
                    }
                }
                ui.add_space(10.0);
                ui.separator();
                ui.label(egui::RichText::new("ФАЙЛЫ ПРОЕКТА").size(10.0).strong().color(Color32::from_gray(150)));
                ui.label("  ◫  Видео     4");
                ui.label("  ≋  Аудио    2");
                ui.label("  ▧  Изображения    0");
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.label(egui::RichText::new("Прокси: не созданы").size(10.0).color(Color32::from_gray(130)));
                    ui.label(egui::RichText::new("3840 × 2160  ·  24 fps").size(10.0).color(Color32::from_gray(130)));
                });
            });
    }

    fn draw_inspector(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("inspector")
            .resizable(true)
            .default_width(270.0)
            .width_range(230.0..=360.0)
            .show(ctx, |ui| {
                ui.heading(match self.page {
                    Page::Color => "Color · Грейдинг",
                    Page::Audio => "Audio · Микшер",
                    Page::Deliver => "Deliver · Экспорт",
                    _ => "Inspector",
                });
                ui.separator();
                match self.page {
                    Page::Color => self.draw_color_inspector(ui),
                    Page::Audio => self.draw_audio_inspector(ui),
                    Page::Deliver => self.draw_deliver_inspector(ui),
                    _ => self.draw_clip_inspector(ui),
                }
            });
    }

    fn draw_clip_inspector(&mut self, ui: &mut egui::Ui) {
        let selected_name = self.selected_clip.and_then(|index| self.clips.get(index)).map(|clip| clip.name.clone());
        ui.label(egui::RichText::new("КЛИП").size(10.0).strong().color(Color32::from_gray(145)));
        ui.label(selected_name.as_deref().unwrap_or("Ничего не выбрано"));
        ui.separator();
        ui.collapsing("Transform", |ui| {
            inspector_value(ui, "Position X", "0.0");
            inspector_value(ui, "Position Y", "0.0");
            inspector_value(ui, "Scale", "1.000");
            inspector_value(ui, "Rotation", "0.0°");
            ui.checkbox(&mut self.lock_aspect, "Пропорции связаны");
        });
        ui.collapsing("Composite", |ui| {
            inspector_value(ui, "Opacity", "100 %");
            inspector_value(ui, "Blend", "Normal");
        });
        ui.collapsing("Speed", |ui| {
            inspector_value(ui, "Скорость", "100 %");
            ui.checkbox(&mut self.reverse, "Reverse");
        });
        ui.add_space(12.0);
        ui.label(egui::RichText::new("КОНТРОЛЬ").size(10.0).strong().color(Color32::from_gray(145)));
        ui.label("Space  Play / Pause");
        ui.label("I / O  In / Out");
        ui.label("B  Split at playhead");
        ui.label("⌫  Delete clip");
        ui.label("Ctrl+Z  Undo");
    }

    fn draw_color_inspector(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("PRIMARY WHEELS").size(10.0).strong().color(Color32::from_gray(145)));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            color_wheel(ui, "LIFT", &mut self.lift, Color32::from_rgb(74, 138, 214));
            color_wheel(ui, "GAMMA", &mut self.gamma, Color32::from_rgb(87, 189, 136));
            color_wheel(ui, "GAIN", &mut self.gain, Color32::from_rgb(221, 161, 74));
        });
        ui.add_space(8.0);
        ui.separator();
        ui.label(egui::RichText::new("PRIMARY ADJUSTMENTS").size(10.0).strong().color(Color32::from_gray(145)));
        for (name, value) in [("Lift", 0.0_f32), ("Gamma", 1.0), ("Gain", 1.0), ("Offset", 0.0), ("Contrast", 1.0), ("Saturation", 1.0)] {
            let mut v = value;
            ui.horizontal(|ui| {
                ui.label(name);
                ui.add(egui::Slider::new(&mut v, if name == "Lift" { -1.0..=1.0 } else { 0.0..=2.0 }).show_value(true));
            });
        }
        ui.separator();
        ui.label(egui::RichText::new("SCOPES").size(10.0).strong().color(Color32::from_gray(145)));
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 86.0), Sense::hover());
        draw_scope(ui.painter(), rect);
    }

    fn draw_audio_inspector(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("MASTER BUS").size(10.0).strong().color(Color32::from_gray(145)));
        ui.add_space(8.0);
        ui.add(egui::Slider::new(&mut self.audio_volume, 0.0..=1.5).text("Volume").show_value(true));
        ui.add(egui::Slider::new(&mut self.audio_pan, -1.0..=1.0).text("Pan").show_value(true));
        ui.separator();
        ui.label("TRACKS");
        for (index, track) in ["A1  Music", "A2  Room tone"].iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(*track);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.checkbox(&mut self.audio_mute[index], "M");
                    ui.checkbox(&mut self.audio_solo[index], "S");
                });
            });
        }
        ui.add_space(12.0);
        ui.label(egui::RichText::new("PEAK METER").size(10.0).strong().color(Color32::from_gray(145)));
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::hover());
        ui.painter().rect_filled(rect, 3.0, Color32::from_gray(38));
        ui.painter().rect_filled(Rect::from_min_size(rect.min, Vec2::new(rect.width() * 0.68, rect.height())), 3.0, Color32::from_rgb(73, 163, 116));
    }

    fn draw_deliver_inspector(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("RENDER PRESETS").size(10.0).strong().color(Color32::from_gray(145)));
        ui.add_space(6.0);
        for (index, preset) in ["H.264 · YouTube 4K", "H.265 · Master 4K", "ProRes 422 HQ", "Audio only · WAV"].iter().enumerate() {
            if ui.selectable_label(self.render_preset == index, *preset).clicked() {
                self.render_preset = index;
            }
        }
        ui.separator();
        inspector_value(ui, "Format", ["MP4 / H.264", "MP4 / H.265", "MOV / ProRes", "WAV 24-bit"][self.render_preset]);
        inspector_value(ui, "Resolution", if self.render_preset == 3 { "Audio only" } else { "3840 × 2160" });
        inspector_value(ui, "Frame rate", "24 fps");
        ui.add(egui::Slider::new(&mut self.render_quality, 1.0..=100.0).text("Quality").show_value(true));
        ui.add_space(8.0);
        let label = if self.render_started { "Очередь рендера не подключена" } else { "Добавить в очередь рендера" };
        if ui.add_sized([ui.available_width(), 34.0], egui::Button::new(label).fill(Color32::from_rgb(45, 110, 98))).clicked() {
            self.render_started = true;
            self.status = "Параметры экспорта выбраны; движок рендера ещё не подключён.".into();
        }
        ui.add_space(8.0);
        ui.label(egui::RichText::new("Очередь").size(10.0).strong().color(Color32::from_gray(145)));
        ui.label("Нет задач");
    }

    fn draw_editing_workspace(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("EDIT  /  MAIN TIMELINE").strong().size(11.0));
                ui.separator();
                if ui.button("⏮").clicked() { self.playhead = 0.0; }
                if ui.button(if self.playing { "⏸" } else { "▶" }).clicked() { self.toggle_playback(); }
                if ui.button("⏭").clicked() { self.playhead += 1.0 / 24.0; }
                ui.label(format_timecode(self.playhead));
                ui.separator();
                ui.label(egui::RichText::new(&self.status).size(10.0).color(Color32::from_gray(155)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("＋").clicked() { self.zoom = (self.zoom * 1.2).min(3.0); }
                    if ui.small_button("－").clicked() { self.zoom = (self.zoom / 1.2).max(0.4); }
                    ui.label(format!("Zoom {:.0}%", self.zoom * 100.0));
                });
            });
            ui.separator();
            let available = ui.available_size();
            let timeline_height = (available.y * 0.35).clamp(175.0, 250.0);
            let viewer_height = (available.y - timeline_height - 8.0).max(180.0);
            ui.horizontal(|ui| {
                let viewer_width = (ui.available_width() - 8.0) / 2.0;
                ui.allocate_ui_with_layout(Vec2::new(viewer_width, viewer_height), Layout::top_down(Align::Min), |ui| {
                    preview_panel(ui, "SOURCE", "mountain_dawn_4k.mov", format_timecode(self.playhead), Color32::from_rgb(24, 42, 54));
                });
                ui.allocate_ui_with_layout(Vec2::new(viewer_width, viewer_height), Layout::top_down(Align::Min), |ui| {
                    preview_panel(ui, "TIMELINE", "Northbound · Sequence 01", format_timecode(self.playhead), Color32::from_rgb(36, 41, 42));
                });
            });
            ui.separator();
            self.timeline_panel(ui, timeline_height);
        });
    }

    fn timeline_panel(&mut self, ui: &mut egui::Ui, height: f32) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("TIMELINE").strong().size(11.0));
            ui.separator();
            ui.label("V1"); ui.label("▰");
            ui.label("A1"); ui.label("≋");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label("24 fps  ·  4K UHD");
                ui.separator();
                ui.label("Snapping  ◈");
            });
        });
        let desired = Vec2::new(ui.available_width(), (height - 26.0).max(120.0));
        let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 3.0, Color32::from_rgb(24, 27, 31));
        let label_width = 72.0;
        let ruler_height = 23.0;
        let track_height = ((rect.height() - ruler_height) / 3.0).max(30.0);
        let timeline_left = rect.left() + label_width;
        let pps = 8.0 * self.zoom;
        for second in 0..=((rect.right() - timeline_left) / pps).ceil() as usize {
            let x = timeline_left + second as f32 * pps;
            painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(if second % 5 == 0 { 1.0 } else { 0.5 }, Color32::from_gray(if second % 5 == 0 { 62 } else { 43 })));
            if second % 5 == 0 {
                painter.text(Pos2::new(x + 3.0, rect.top() + 11.0), Align2::LEFT_CENTER, format!("{second}s"), FontId::proportional(10.0), Color32::from_gray(155));
            }
        }
        for track in 0..3 {
            let y = rect.top() + ruler_height + track as f32 * track_height;
            let track_rect = Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), track_height));
            painter.rect_filled(track_rect, 0.0, if track % 2 == 0 { Color32::from_rgb(31, 34, 39) } else { Color32::from_rgb(28, 31, 36) });
            painter.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0, Color32::from_gray(48)));
            painter.text(Pos2::new(rect.left() + 10.0, y + track_height * 0.5), Align2::LEFT_CENTER, ["V1", "A2", "A1"][track], FontId::proportional(11.0), Color32::from_gray(165));
        }
        for (index, clip) in self.clips.iter().enumerate() {
            let x = timeline_left + clip.start * pps;
            let y = rect.top() + ruler_height + clip.track as f32 * track_height + 4.0;
            let width = (clip.duration * pps).max(12.0);
            let clip_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, track_height - 8.0));
            if !clip_rect.intersects(rect) { continue; }
            let selected = self.selected_clip == Some(index);
            painter.rect_filled(clip_rect, 4.0, clip.color);
            painter.rect_stroke(clip_rect, 4.0, Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { Color32::WHITE } else { clip.color.gamma_multiply(1.35) }), egui::StrokeKind::Inside);
            painter.text(clip_rect.left_center() + Vec2::new(7.0, 0.0), Align2::LEFT_CENTER, &clip.name, FontId::proportional(10.0), Color32::WHITE);
        }
        let play_x = timeline_left + self.playhead * pps;
        painter.line_segment([Pos2::new(play_x, rect.top()), Pos2::new(play_x, rect.bottom())], Stroke::new(2.0, Color32::from_rgb(246, 84, 90)));
        painter.circle_filled(Pos2::new(play_x, rect.top() + 2.0), 4.0, Color32::from_rgb(246, 84, 90));
        if response.clicked() || response.dragged() {
            if let Some(pointer) = response.interact_pointer_pos() {
                if pointer.x >= timeline_left {
                    self.playhead = ((pointer.x - timeline_left) / pps).max(0.0);
                    if response.clicked() {
                        for (index, clip) in self.clips.iter().enumerate() {
                            let x = timeline_left + clip.start * pps;
                            let y = rect.top() + ruler_height + clip.track as f32 * track_height + 4.0;
                            let clip_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new((clip.duration * pps).max(12.0), track_height - 8.0));
                            if clip_rect.contains(pointer) { self.selected_clip = Some(index); break; }
                        }
                    }
                }
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (space, key_i, key_o, key_b, delete, undo, redo, save, minus, plus, key_j, key_k, key_l) = ctx.input(|input| {
            let ctrl = input.modifiers.ctrl || input.modifiers.command;
            (
                input.key_pressed(egui::Key::Space), input.key_pressed(egui::Key::I), input.key_pressed(egui::Key::O),
                input.key_pressed(egui::Key::B) && !ctrl,
                input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace),
                input.key_pressed(egui::Key::Z) && ctrl && !input.modifiers.shift,
                input.key_pressed(egui::Key::Z) && ctrl && input.modifiers.shift,
                input.key_pressed(egui::Key::S) && ctrl,
                input.key_pressed(egui::Key::Minus), input.key_pressed(egui::Key::Plus) || input.key_pressed(egui::Key::Equals),
                input.key_pressed(egui::Key::J), input.key_pressed(egui::Key::K), input.key_pressed(egui::Key::L),
            )
        });
        if space { self.toggle_playback(); }
        if key_i { self.mark_in = Some(self.playhead); self.status = format!("In: {}", format_timecode(self.playhead)); }
        if key_o { self.mark_out = Some(self.playhead); self.status = format!("Out: {}", format_timecode(self.playhead)); }
        if key_b { self.split_selected_clip(); }
        if delete { self.delete_selected_clip(); }
        if undo { self.undo(); }
        if redo { self.redo(); }
        if save { self.status = "Сохранение проекта пока не подключено — файл не записан.".into(); }
        if minus { self.zoom = (self.zoom / 1.15).max(0.4); }
        if plus { self.zoom = (self.zoom * 1.15).min(3.0); }
        if key_j { self.playback_rate = -1.0; self.playing = true; self.last_tick = Instant::now(); }
        if key_k { self.playing = false; }
        if key_l { self.playback_rate = 1.0; self.playing = true; self.last_tick = Instant::now(); }
    }

    fn advance_playhead(&mut self) {
        let now = Instant::now();
        if self.playing {
            self.playhead += now.duration_since(self.last_tick).as_secs_f32() * self.playback_rate;
            if self.playhead > 60.0 { self.playhead = 0.0; }
            if self.playhead < 0.0 { self.playhead = 0.0; self.playing = false; }
        }
        self.last_tick = now;
    }

    fn toggle_playback(&mut self) {
        self.playing = !self.playing;
        self.last_tick = Instant::now();
    }

    fn remember_edit(&mut self) {
        self.undo_stack.push(self.clips.clone());
        if self.undo_stack.len() > 100 { self.undo_stack.remove(0); }
        self.redo_stack.clear();
    }

    fn split_selected_clip(&mut self) {
        let Some(index) = self.selected_clip else { return; };
        let Some(clip) = self.clips.get(index).cloned() else { return; };
        let split_at = self.playhead - clip.start;
        if split_at < 0.15 || split_at > clip.duration - 0.15 {
            self.status = "Позиция курсора вне выбранного клипа.".into();
            return;
        }
        self.remember_edit();
        self.clips[index].duration = split_at;
        let mut right = clip;
        right.start = self.playhead;
        right.duration -= split_at;
        self.clips.insert(index + 1, right);
        self.selected_clip = Some(index + 1);
        self.status = "Клип разделён по курсору (B).".into();
    }

    fn delete_selected_clip(&mut self) {
        let Some(index) = self.selected_clip else { return; };
        if index >= self.clips.len() { return; }
        self.remember_edit();
        self.clips.remove(index);
        self.selected_clip = if self.clips.is_empty() { None } else { Some(index.min(self.clips.len() - 1)) };
        self.status = "Клип удалён.".into();
    }

    fn undo(&mut self) {
        if let Some(previous) = self.undo_stack.pop() {
            self.redo_stack.push(std::mem::replace(&mut self.clips, previous));
            self.selected_clip = self.selected_clip.filter(|index| *index < self.clips.len());
            self.status = "Отменено.".into();
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(std::mem::replace(&mut self.clips, next));
            self.selected_clip = self.selected_clip.filter(|index| *index < self.clips.len());
            self.status = "Повторено.".into();
        }
    }

    fn start_update(&mut self, ctx: &egui::Context) {
        self.updating = true;
        self.status = "Проверяем обновления…".to_owned();
        let tx = self.result_tx.clone();
        let repaint_context = ctx.clone();
        thread::spawn(move || {
            let result = check_update_and_build();
            let _ = tx.send(result);
            repaint_context.request_repaint();
        });
    }
}

fn preview_panel(ui: &mut egui::Ui, title: &str, source: &str, timecode: String, base: Color32) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(title).size(10.0).strong().color(Color32::from_gray(165)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(egui::RichText::new("FIT  ▾").size(10.0).color(Color32::from_gray(150)));
        });
    });
    let width = ui.available_width();
    let image_height = (ui.available_height() - 31.0).max(90.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, image_height), Sense::hover());
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 3.0, base);
    let horizon = rect.top() + rect.height() * 0.58;
    painter.rect_filled(Rect::from_min_max(Pos2::new(rect.left(), horizon), rect.max), 0.0, base.gamma_multiply(0.68));
    painter.line_segment([Pos2::new(rect.left() + 12.0, horizon), Pos2::new(rect.right() - 12.0, horizon)], Stroke::new(1.0, Color32::from_white_alpha(32)));
    for offset in [0.22, 0.41, 0.63, 0.82] {
        let x = rect.left() + rect.width() * offset;
        painter.line_segment([Pos2::new(x, rect.top() + 8.0), Pos2::new(x, rect.bottom() - 8.0)], Stroke::new(0.5, Color32::from_white_alpha(18)));
    }
    painter.circle_stroke(rect.center(), rect.height() * 0.19, Stroke::new(1.0, Color32::from_white_alpha(44)));
    painter.text(rect.center(), Align2::CENTER_CENTER, "▶", FontId::proportional(25.0), Color32::from_white_alpha(200));
    painter.text(Pos2::new(rect.left() + 9.0, rect.top() + 11.0), Align2::LEFT_TOP, source, FontId::proportional(10.0), Color32::from_white_alpha(205));
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(timecode).monospace().size(10.0).color(Color32::from_gray(190)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(egui::RichText::new("▣  100%    ◉").size(10.0).color(Color32::from_gray(145)));
        });
    });
}

fn color_wheel(ui: &mut egui::Ui, label: &str, value: &mut [f32; 2], accent: Color32) {
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(label).size(9.0).strong().color(Color32::from_gray(175)));
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(74.0), Sense::drag());
        let center = rect.center();
        let radius = rect.width() * 0.46;
        let painter = ui.painter();
        for segment in 0..36 {
            let a0 = std::f32::consts::TAU * segment as f32 / 36.0;
            let a1 = std::f32::consts::TAU * (segment + 1) as f32 / 36.0;
            let hue = segment as f32 / 36.0;
            let points = vec![center, center + Vec2::angled(a0) * radius, center + Vec2::angled(a1) * radius];
            painter.add(egui::Shape::convex_polygon(points, hsv(hue, 0.85, 0.72), Stroke::NONE));
        }
        painter.circle_filled(center, radius * 0.26, Color32::from_rgb(40, 43, 47));
        painter.circle_stroke(center, radius, Stroke::new(1.0, Color32::from_gray(112)));
        if response.dragged() || response.clicked() {
            if let Some(pointer) = response.interact_pointer_pos() {
                value[0] = ((pointer.x - center.x) / radius).clamp(-1.0, 1.0);
                value[1] = ((pointer.y - center.y) / radius).clamp(-1.0, 1.0);
            }
        }
        let marker = center + Vec2::new(value[0], value[1]) * radius * 0.72;
        painter.circle_filled(marker, 4.0, accent);
        painter.circle_stroke(marker, 5.5, Stroke::new(1.0, Color32::WHITE));
    });
}

fn hsv(hue: f32, saturation: f32, value: f32) -> Color32 {
    let h = (hue.rem_euclid(1.0) * 6.0).floor() as i32;
    let f = hue.rem_euclid(1.0) * 6.0 - h as f32;
    let p = value * (1.0 - saturation);
    let q = value * (1.0 - f * saturation);
    let t = value * (1.0 - (1.0 - f) * saturation);
    let (r, g, b) = match h % 6 {
        0 => (value, t, p), 1 => (q, value, p), 2 => (p, value, t),
        3 => (p, q, value), 4 => (t, p, value), _ => (value, p, q),
    };
    Color32::from_rgb((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

fn draw_scope(painter: &egui::Painter, rect: Rect) {
    painter.rect_filled(rect, 4.0, Color32::from_rgb(23, 27, 29));
    for i in 1..4 {
        let y = rect.top() + rect.height() * i as f32 / 4.0;
        painter.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(0.5, Color32::from_gray(52)));
    }
    let mut points = Vec::new();
    for i in 0..32 {
        let x = rect.left() + rect.width() * i as f32 / 31.0;
        let wave = (i as f32 * 0.43).sin() * 0.16 + (i as f32 * 0.17).cos() * 0.09;
        let y = rect.center().y - wave * rect.height() - ((i * 11 % 17) as f32 / 17.0) * rect.height() * 0.18;
        points.push(Pos2::new(x, y));
    }
    painter.add(egui::Shape::line(points, Stroke::new(1.3, Color32::from_rgb(74, 187, 141))));
}

fn inspector_value(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).size(11.0).color(Color32::from_gray(155)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(egui::RichText::new(value).monospace().size(11.0));
        });
    });
}

fn format_timecode(seconds: f32) -> String {
    let total_frames = (seconds.max(0.0) * 24.0) as u64;
    let frames = total_frames % 24;
    let total_seconds = total_frames / 24;
    let secs = total_seconds % 60;
    let minutes = (total_seconds / 60) % 60;
    let hours = total_seconds / 3600;
    format!("{hours:02}:{minutes:02}:{secs:02}:{frames:02}")
}

fn check_update_and_build() -> Result<String, String> {
    let root = env!("CARGO_MANIFEST_DIR");
    let fetch = run(root, "git", &["fetch", "origin"])?;
    ensure_success("git fetch origin", &fetch)?;
    let branch = output_text(run(root, "git", &["branch", "--show-current"])?)?;
    if branch.is_empty() { return Err("не удалось определить текущую Git-ветку".to_owned()); }
    let upstream_output = run(root, "git", &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])?;
    let has_configured_upstream = upstream_output.status.success();
    let upstream = if has_configured_upstream { output_text(upstream_output)? } else { format!("origin/{branch}") };
    let remote_ref = run(root, "git", &["rev-parse", "--verify", &upstream])?;
    if !remote_ref.status.success() { return Err(format!("ветка {upstream} не найдена; настройте upstream для текущей ветки")); }
    let commits = output_text(run(root, "git", &["rev-list", "--count", &format!("HEAD..{upstream}")])?)?;
    let new_commits = commits.parse::<u64>().map_err(|_| "не удалось определить число новых коммитов".to_owned())?;
    if new_commits == 0 { return Ok("Обновлений нет — установлена последняя версия.".to_owned()); }
    let can_fast_forward = run(root, "git", &["merge-base", "--is-ancestor", "HEAD", &upstream])?;
    if !can_fast_forward.status.success() { return Err("локальная ветка разошлась с GitHub; автоматическое обновление остановлено".to_owned()); }
    let pull = if has_configured_upstream { run(root, "git", &["pull", "--ff-only"])? } else { run(root, "git", &["pull", "--ff-only", "origin", &branch])? };
    ensure_success("git pull", &pull)?;
    let build = run(root, "cargo", &["build", "--release"])?;
    ensure_success("cargo build --release", &build)?;
    Ok(format!("Обновлено ({new_commits} новых коммитов), сборка готова. Перезапустите KadrixStudio, чтобы применить изменения."))
}

fn run(directory: &str, program: &str, args: &[&str]) -> Result<Output, String> {
    Command::new(program).args(args).current_dir(directory).output().map_err(|error| format!("не удалось запустить {program}: {error}"))
}

fn ensure_success(description: &str, output: &Output) -> Result<(), String> {
    if output.status.success() { return Ok(()); }
    let details = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let details = if details.is_empty() { String::from_utf8_lossy(&output.stdout).trim().to_owned() } else { details };
    Err(if details.is_empty() { format!("{description} завершилась с кодом {}", output.status) } else { format!("{description}: {details}") })
}

fn output_text(output: Output) -> Result<String, String> {
    if !output.status.success() { return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()); }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "KadrixStudio",
        options,
        Box::new(|creation_context| {
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = Color32::from_rgb(29, 32, 37);
            visuals.window_fill = Color32::from_rgb(29, 32, 37);
            visuals.extreme_bg_color = Color32::from_rgb(19, 21, 25);
            visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(29, 32, 37);
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(43, 47, 53);
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(56, 65, 71);
            visuals.widgets.active.bg_fill = Color32::from_rgb(46, 112, 101);
            creation_context.egui_ctx.set_visuals(visuals);
            Ok(Box::new(KadrixApp::default()))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timecode_formats_frames_and_rollover() {
        assert_eq!(format_timecode(3.2), "00:00:03:04");
        assert_eq!(format_timecode(60.0), "00:01:00:00");
    }

    #[test]
    fn split_supports_undo_and_redo() {
        let mut app = KadrixApp::default();
        app.selected_clip = Some(0);
        app.playhead = 3.0;
        app.split_selected_clip();
        assert_eq!(app.clips.len(), 7);
        assert_eq!(app.clips[0].duration, 3.0);
        assert_eq!(app.clips[1].start, 3.0);
        app.undo();
        assert_eq!(app.clips.len(), 6);
        app.redo();
        assert_eq!(app.clips.len(), 7);
    }
}
