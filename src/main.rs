mod media;

use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use media::{Clip, Frame, FrameRequest, Media, PreviewTarget, FRAME_HEIGHT, FRAME_WIDTH};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Workspace { Media, Cut, Edit, Color, Audio, Deliver }

impl Workspace {
    const ALL: [(Self, &'static str); 6] = [
        (Self::Media, "MEDIA"), (Self::Cut, "CUT"), (Self::Edit, "EDIT"),
        (Self::Color, "COLOR"), (Self::Audio, "AUDIO"), (Self::Deliver, "DELIVER"),
    ];
}

enum AppEvent {
    Files(Vec<PathBuf>),
    Probed(Result<Media, String>),
    ExportStarted,
    ExportFinished(Result<String, String>),
    UpdateFinished(Result<String, String>),
}

#[derive(Clone, Copy)]
enum DragMode { Move, TrimStart, TrimEnd }

#[derive(Clone, Copy)]
struct DragState { clip_id: u64, mode: DragMode, pointer_x: f32, start: f64, source_in: f64, duration: f64 }

struct KadrixApp {
    events_tx: Sender<AppEvent>,
    events_rx: Receiver<AppEvent>,
    frame_requests: Sender<FrameRequest>,
    frame_request_rx: Option<Receiver<FrameRequest>>,
    frame_worker_started: bool,
    repaint_context: Option<egui::Context>,
    frame_tx: SyncSender<Frame>,
    frame_rx: Receiver<Frame>,
    source_generation: Arc<AtomicU64>,
    timeline_generation: Arc<AtomicU64>,
    media: Vec<Media>,
    clips: Vec<Clip>,
    selected_media: Option<u64>,
    selected_clip: Option<u64>,
    source_texture: Option<egui::TextureHandle>,
    timeline_texture: Option<egui::TextureHandle>,
    next_id: u64,
    status: String,
    workspace: Workspace,
    playing: bool,
    last_tick: Instant,
    playhead: f64,
    playback_clip: Option<u64>,
    playback_stop: Option<Arc<AtomicBool>>,
    audio_player: Option<Child>,
    exporting: bool,
    updating: bool,
    zoom: f32,
    timeline_offset: f64,
    drag: Option<DragState>,
    undo_stack: Vec<(Vec<Clip>, Option<u64>)>,
    redo_stack: Vec<(Vec<Clip>, Option<u64>)>,
    project_name: String,
}

impl Default for KadrixApp {
    fn default() -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        let (request_tx, request_rx) = mpsc::channel();
        let (frame_tx, frame_rx) = mpsc::sync_channel(2);
        let source_generation = Arc::new(AtomicU64::new(0));
        let timeline_generation = Arc::new(AtomicU64::new(0));
        Self {
            events_tx, events_rx, frame_requests: request_tx, frame_request_rx: Some(request_rx), frame_worker_started: false,
            repaint_context: None, frame_tx, frame_rx,
            source_generation, timeline_generation, media: Vec::new(), clips: Vec::new(),
            selected_media: None, selected_clip: None, source_texture: None, timeline_texture: None,
            next_id: 1, status: "Импортируйте медиафайлы или перетащите их в окно.".into(),
            workspace: Workspace::Edit, playing: false, last_tick: Instant::now(), playhead: 0.0,
            playback_clip: None, playback_stop: None, audio_player: None, exporting: false,
            updating: false, zoom: 1.0, timeline_offset: 0.0, drag: None, undo_stack: Vec::new(), redo_stack: Vec::new(),
            project_name: "Новый проект".into(),
        }
    }
}

impl eframe::App for KadrixApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.repaint_context = Some(ctx.clone());
        if !self.frame_worker_started {
            if let Some(requests) = self.frame_request_rx.take() {
                let repaint = ctx.clone();
                let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || repaint.request_repaint());
                media::start_frame_worker(requests, self.frame_tx.clone(), self.source_generation.clone(), self.timeline_generation.clone(), wake);
                self.frame_worker_started = true;
            }
        }
        self.receive_events(ctx);
        let dropped = ctx.input(|input| input.raw.dropped_files.iter().filter_map(|file| file.path.clone()).collect::<Vec<_>>());
        if !dropped.is_empty() { self.probe_paths(dropped); }
        self.handle_shortcuts(ctx);
        self.advance_playback();
        self.draw_toolbar(ctx);
        self.draw_workspace_tabs(ctx);
        self.draw_media_panel(ctx);
        self.draw_inspector(ctx);
        self.draw_editor(ctx);
        if self.playing || self.updating || self.exporting {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }
}

impl Drop for KadrixApp {
    fn drop(&mut self) { self.stop_playback(); }
}

impl KadrixApp {
    fn receive_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events_rx.try_recv() {
            match event {
                AppEvent::Files(paths) => self.probe_paths(paths),
                AppEvent::Probed(result) => match result {
                    Ok(asset) => {
                        let track = if asset.has_video { 0 } else { 1 };
                        let start = self.clips.iter().filter(|clip| clip.track == track).map(Clip::end).fold(0.0_f64, f64::max);
                        let clip = Clip { id: self.next_id, media_id: asset.id, track, start, source_in: 0.0, duration: asset.duration, volume: 1.0, scale: 1.0, brightness: 0.0, contrast: 1.0, saturation: 1.0 };
                        self.next_id += 1;
                        self.selected_media = Some(asset.id);
                        self.selected_clip = Some(clip.id);
                        self.status = format!("Добавлено: {} · {:.1} сек", asset.name(), asset.duration);
                        let id = asset.id;
                        let path = asset.path.clone();
                        self.media.push(asset);
                        self.clips.push(clip);
                        if asset_has_video(&self.media, id) {
                            self.request_frame(PreviewTarget::Source, path.clone(), 0.0);
                            if track == 0 { self.request_frame(PreviewTarget::Timeline, path, 0.0); }
                        } else {
                            self.source_texture = None;
                            self.source_generation.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                    Err(error) => self.status = error,
                },
                AppEvent::ExportStarted => { self.exporting = true; self.status = "Рендер MP4 выполняется в фоне…".into(); }
                AppEvent::ExportFinished(result) => {
                    self.exporting = false;
                    self.status = result.unwrap_or_else(|error| format!("Ошибка экспорта: {error}"));
                }
                AppEvent::UpdateFinished(result) => {
                    self.updating = false;
                    self.status = result.unwrap_or_else(|error| format!("Ошибка обновления: {error}"));
                }
            }
        }
        while let Ok(frame) = self.frame_rx.try_recv() {
            let expected = match frame.target {
                PreviewTarget::Source => self.source_generation.load(Ordering::Acquire),
                PreviewTarget::Timeline => self.timeline_generation.load(Ordering::Acquire),
            };
            if frame.generation != expected || frame.rgba.len() != FRAME_WIDTH * FRAME_HEIGHT * 4 { continue; }
            let image = egui::ColorImage::from_rgba_unmultiplied([FRAME_WIDTH, FRAME_HEIGHT], &frame.rgba);
            match frame.target {
                PreviewTarget::Source => set_texture(ctx, &mut self.source_texture, "source-frame", image),
                PreviewTarget::Timeline => set_texture(ctx, &mut self.timeline_texture, "timeline-frame", image),
            }
        }
    }

    fn draw_toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("KADRIX STUDIO").size(16.0).strong().color(Color32::from_rgb(100, 195, 173)));
                ui.separator();
                ui.label(&self.project_name);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let refresh = ui.add_enabled(!self.updating, egui::Button::new("Обновить"));
                    if refresh.clicked() { self.start_update(); }
                    let export = ui.add_enabled(!self.exporting && !self.clips.is_empty(), egui::Button::new(if self.exporting { "Рендер…" } else { "Экспорт MP4" }));
                    if export.clicked() { self.choose_export(); }
                    let import = ui.button("Импорт файлов");
                    if import.clicked() { self.choose_media(); }
                    if self.updating { ui.spinner(); }
                    if self.exporting { ui.spinner(); }
                });
            });
            ui.add_space(4.0);
        });
    }

    fn draw_workspace_tabs(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("workspace_tabs").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_centered(|ui| {
                for (workspace, label) in Workspace::ALL {
                    let selected = self.workspace == workspace;
                    let button = egui::Button::new(egui::RichText::new(label).strong().size(12.0));
                    let button = if selected { button.fill(Color32::from_rgb(37, 73, 67)).stroke(Stroke::new(1.0, Color32::from_rgb(80, 171, 150))) } else { button };
                    if ui.add_sized([92.0, 32.0], button).clicked() { self.workspace = workspace; }
                }
            });
            ui.add_space(4.0);
        });
    }

    fn draw_media_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("media_bin").resizable(true).default_width(240.0).width_range(180.0..=340.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Медиа");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Добавить").clicked() { self.choose_media(); }
                });
            });
            ui.label(egui::RichText::new(format!("{} ФАЙЛОВ", self.media.len())).size(10.0).color(Color32::from_gray(145)));
            ui.separator();
            if self.media.is_empty() {
                ui.label("Здесь появятся импортированные видео и аудио.");
                ui.add_space(8.0);
                ui.label("Перетащите файлы в окно или нажмите «Добавить». ");
            }
            let assets: Vec<(u64, String, String)> = self.media.iter().map(|asset| {
                let kind = if asset.has_video { format!("Видео · {}×{}", asset.width, asset.height) } else { "Аудио".into() };
                (asset.id, asset.name(), kind)
            }).collect();
            for (id, name, detail) in assets {
                let selected = self.selected_media == Some(id);
                if ui.selectable_label(selected, name.clone()).clicked() {
                    self.selected_media = Some(id);
                    if let Some(asset) = self.media.iter().find(|asset| asset.id == id) {
                        let path = asset.path.clone();
                        let has_video = asset.has_video;
                        if has_video { self.request_frame(PreviewTarget::Source, path, 0.0); }
                        else { self.source_texture = None; self.source_generation.fetch_add(1, Ordering::AcqRel); }
                    }
                }
                ui.label(egui::RichText::new(detail).size(10.0).color(Color32::from_gray(135)));
            }
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                ui.separator();
                ui.label(egui::RichText::new("Перетаскивание файлов в окно поддерживается").size(10.0).color(Color32::from_gray(135)));
            });
        });
    }

    fn draw_inspector(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("inspector").resizable(true).default_width(260.0).width_range(220.0..=370.0).show(ctx, |ui| {
            let title = match self.workspace { Workspace::Color => "Цвет", Workspace::Audio => "Аудио", Workspace::Deliver => "Экспорт", _ => "Inspector" };
            ui.heading(title);
            ui.separator();
            if self.workspace == Workspace::Deliver {
                ui.label("Формат вывода: MP4");
                ui.label("Видео: H.264 · 1920×1080 · 24 fps");
                ui.label("Аудио: AAC · 48 kHz");
                ui.add_space(8.0);
                if ui.add_enabled(!self.exporting && !self.clips.is_empty(), egui::Button::new("Выбрать файл и начать рендер")).clicked() { self.choose_export(); }
                ui.label("Рендер запускает системный FFmpeg.");
                return;
            }
            let Some(clip_id) = self.selected_clip else {
                ui.label("Выберите клип на таймлайне.");
                return;
            };
            let Some(index) = self.clips.iter().position(|clip| clip.id == clip_id) else { return; };
            let asset = self.media.iter().find(|asset| asset.id == self.clips[index].media_id).cloned();
            if let Some(asset) = asset {
                ui.label(egui::RichText::new(asset.name()).strong());
                ui.label(format!("Длительность источника: {:.2} сек", asset.duration));
            }
            ui.separator();
            ui.label("Transform");
            let mut scale = self.clips[index].scale as f32;
            if ui.add(egui::Slider::new(&mut scale, 0.5..=2.0).text("Масштаб")).changed() {
                self.remember_edit();
                self.clips[index].scale = scale as f64;
            }
            if self.workspace == Workspace::Color {
                ui.separator();
                ui.label("Коррекция выбранного клипа");
                self.clip_slider(index, ui, "Яркость", -1.0..=1.0, |clip| clip.brightness, |clip, v| clip.brightness = v);
                self.clip_slider(index, ui, "Контраст", 0.0..=3.0, |clip| clip.contrast, |clip, v| clip.contrast = v);
                self.clip_slider(index, ui, "Насыщенность", 0.0..=3.0, |clip| clip.saturation, |clip, v| clip.saturation = v);
            } else if self.workspace == Workspace::Audio {
                ui.separator();
                self.clip_slider(index, ui, "Громкость", 0.0..=2.0, |clip| clip.volume, |clip, v| clip.volume = v);
            } else {
                ui.separator();
                let old_end = self.clips[index].source_in + self.clips[index].duration;
                let source_duration = self.media.iter().find(|asset| asset.id == self.clips[index].media_id).map(|asset| asset.duration).unwrap_or(old_end);
                let mut start = self.clips[index].source_in as f32;
                if ui.add(egui::Slider::new(&mut start, 0.0..=(source_duration - 0.05).max(0.0) as f32).text("Начало источника")).changed() {
                    self.remember_edit();
                    self.clips[index].source_in = start as f64;
                    self.clips[index].duration = (old_end - start as f64).max(0.05);
                }
                ui.label(format!("Позиция: {:.2} сек", self.clips[index].start));
                ui.label(format!("Длина: {:.2} сек", self.clips[index].duration));
            }
            ui.add_space(12.0);
            ui.label(egui::RichText::new(&self.status).size(10.0).color(Color32::from_gray(150)));
        });
    }

    fn clip_slider<F, G>(&mut self, index: usize, ui: &mut egui::Ui, label: &str, range: std::ops::RangeInclusive<f32>, get: F, set: G)
    where F: Fn(&Clip) -> f64, G: Fn(&mut Clip, f64) {
        let mut value = get(&self.clips[index]) as f32;
        if ui.add(egui::Slider::new(&mut value, range).text(label)).changed() {
            self.remember_edit();
            set(&mut self.clips[index], value as f64);
        }
    }

    fn draw_editor(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("{}  ·  {} клипов", self.project_name, self.clips.len()));
                ui.separator();
                if ui.button("Начало").clicked() { self.playhead = 0.0; self.timeline_offset = 0.0; self.seek_timeline(); }
                if ui.button(if self.playing { "Пауза" } else { "Воспроизвести" }).clicked() { self.toggle_playback(); }
                if ui.button("Кадр назад").clicked() { self.playhead = (self.playhead - 1.0 / 24.0).max(0.0); self.seek_timeline(); }
                if ui.button("Кадр вперёд").clicked() { self.playhead += 1.0 / 24.0; self.seek_timeline(); }
                ui.label(format_timecode(self.playhead));
                ui.separator();
                ui.label(egui::RichText::new(&self.status).size(10.0).color(Color32::from_gray(150)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Вправо 10с").clicked() { self.timeline_offset += 10.0; }
                    if ui.small_button("Влево 10с").clicked() { self.timeline_offset = (self.timeline_offset - 10.0).max(0.0); }
                    if ui.small_button("+").clicked() { self.zoom = (self.zoom * 1.2).min(4.0); }
                    if ui.small_button("-").clicked() { self.zoom = (self.zoom / 1.2).max(0.35); }
                    ui.label(format!("Масштаб {:.0}%", self.zoom * 100.0));
                });
            });
            ui.separator();
            let available = ui.available_size();
            let timeline_height = (available.y * 0.34).clamp(175.0, 280.0);
            let viewer_height = (available.y - timeline_height - 8.0).max(170.0);
            ui.horizontal(|ui| {
                let viewer_width = (ui.available_width() - 8.0) / 2.0;
                ui.allocate_ui_with_layout(Vec2::new(viewer_width, viewer_height), Layout::top_down(Align::Min), |ui| {
                    self.preview_panel(ui, "SOURCE", self.source_texture.as_ref(), "Выберите медиафайл для просмотра");
                });
                ui.allocate_ui_with_layout(Vec2::new(viewer_width, viewer_height), Layout::top_down(Align::Min), |ui| {
                    self.preview_panel(ui, "TIMELINE", self.timeline_texture.as_ref(), "Добавьте видеоклип на таймлайн");
                });
            });
            ui.separator();
            self.timeline_panel(ui, timeline_height);
        });
    }

    fn preview_panel(&self, ui: &mut egui::Ui, title: &str, texture: Option<&egui::TextureHandle>, hint: &str) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(title).size(10.0).strong().color(Color32::from_gray(165)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| { ui.label("FFmpeg preview"); });
        });
        let height = (ui.available_height() - 20.0).max(100.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(13, 15, 18));
        if let Some(texture) = texture {
            let image_rect = contain_rect(rect, FRAME_WIDTH as f32 / FRAME_HEIGHT as f32);
            ui.painter().image(texture.id(), image_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        } else {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, hint, FontId::proportional(13.0), Color32::from_gray(135));
        }
    }

    fn timeline_panel(&mut self, ui: &mut egui::Ui, height: f32) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("ТАЙМЛАЙН").strong());
            ui.separator();
            ui.label("V1 видео");
            ui.label("A1 аудио");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label("S / B — разрезать · Delete — удалить"));
        });
        let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), (height - 25.0).max(130.0)), Sense::click_and_drag());
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 3.0, Color32::from_rgb(22, 25, 29));
        let label_width = 66.0;
        let ruler_h = 22.0;
        let lane_h = ((rect.height() - ruler_h) / 2.0).max(36.0);
        let left = rect.left() + label_width;
        let pps = 9.0 * self.zoom;
        let visible_seconds = ((rect.right() - left) / pps).ceil() as usize;
        for second in (0..=visible_seconds).step_by(2) {
            let x = left + second as f32 * pps;
            painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(0.5, Color32::from_gray(48)));
            painter.text(Pos2::new(x + 3.0, rect.top() + 10.0), Align2::LEFT_CENTER, format!("{:.0}s", self.timeline_offset + second as f64), FontId::proportional(9.0), Color32::from_gray(145));
        }
        for track in 0..2 {
            let y = rect.top() + ruler_h + track as f32 * lane_h;
            let lane = Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), lane_h));
            painter.rect_filled(lane, 0.0, if track == 0 { Color32::from_rgb(29, 33, 38) } else { Color32::from_rgb(26, 30, 34) });
            painter.text(Pos2::new(rect.left() + 10.0, y + lane_h * 0.5), Align2::LEFT_CENTER, if track == 0 { "V1" } else { "A1" }, FontId::proportional(11.0), Color32::from_gray(170));
        }
        let mut hit_rects = Vec::new();
        for clip in &self.clips {
            let y = rect.top() + ruler_h + clip.track.min(1) as f32 * lane_h + 4.0;
            let x = left + (clip.start - self.timeline_offset) as f32 * pps;
            let width = (clip.duration as f32 * pps).max(16.0);
            let clip_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, lane_h - 8.0));
            if !clip_rect.intersects(rect) { continue; }
            let selected = self.selected_clip == Some(clip.id);
            let asset_name = self.media.iter().find(|asset| asset.id == clip.media_id).map(Media::name).unwrap_or_else(|| "Источник отсутствует".into());
            let tint = if clip.track == 0 { Color32::from_rgb(48, 111, 132) } else { Color32::from_rgb(102, 82, 52) };
            painter.rect_filled(clip_rect, 3.0, tint);
            painter.rect_stroke(clip_rect, 3.0, Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { Color32::WHITE } else { tint.gamma_multiply(1.2) }), egui::StrokeKind::Inside);
            painter.text(clip_rect.left_center() + Vec2::new(6.0, 0.0), Align2::LEFT_CENTER, asset_name, FontId::proportional(10.0), Color32::WHITE);
            hit_rects.push((clip.id, clip_rect));
        }
        let play_x = left + (self.playhead - self.timeline_offset) as f32 * pps;
        painter.line_segment([Pos2::new(play_x, rect.top()), Pos2::new(play_x, rect.bottom())], Stroke::new(1.5, Color32::from_rgb(232, 91, 83)));
        if response.drag_started() {
            if let Some(pointer) = response.interact_pointer_pos() {
                if let Some((clip_id, clip_rect)) = hit_rects.iter().find(|(_, clip_rect)| clip_rect.contains(pointer)) {
                    let clip_data = self.clips.iter().find(|clip| clip.id == *clip_id).map(|clip| (clip.start, clip.source_in, clip.duration));
                    if let Some((start, source_in, duration)) = clip_data {
                        self.remember_edit();
                        self.selected_clip = Some(*clip_id);
                        let edge = 8.0;
                        let mode = if pointer.x < clip_rect.left() + edge { DragMode::TrimStart } else if pointer.x > clip_rect.right() - edge { DragMode::TrimEnd } else { DragMode::Move };
                        self.drag = Some(DragState { clip_id: *clip_id, mode, pointer_x: pointer.x, start, source_in, duration });
                    }
                }
            }
        }
        if response.dragged() {
            if let (Some(pointer), Some(drag)) = (response.interact_pointer_pos(), self.drag) {
                let delta = (pointer.x - drag.pointer_x) as f64 / pps as f64;
                let source_duration = self.clips.iter().find(|clip| clip.id == drag.clip_id)
                    .and_then(|clip| self.media.iter().find(|asset| asset.id == clip.media_id))
                    .map(|asset| asset.duration).unwrap_or(f64::MAX);
                if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == drag.clip_id) {
                    match drag.mode {
                        DragMode::Move => clip.start = (drag.start + delta).max(0.0),
                        DragMode::TrimStart => {
                            let shift = delta.clamp((-drag.start).max(-drag.source_in), drag.duration - 0.05);
                            clip.start = drag.start + shift;
                            clip.source_in = drag.source_in + shift;
                            clip.duration = (drag.duration - shift).max(0.05);
                        }
                        DragMode::TrimEnd => clip.duration = (drag.duration + delta).clamp(0.05, (source_duration - drag.source_in).max(0.05)),
                    }
                }
            }
        }
        if response.drag_stopped() { self.drag = None; self.seek_timeline(); }
        if response.clicked() {
            if let Some(pointer) = response.interact_pointer_pos() {
                self.playhead = (self.timeline_offset + ((pointer.x - left) / pps).max(0.0) as f64).max(0.0);
                if let Some((id, _)) = hit_rects.iter().find(|(_, clip_rect)| clip_rect.contains(pointer)) { self.selected_clip = Some(*id); }
                self.seek_timeline();
            }
        }
    }

    fn request_frame(&self, target: PreviewTarget, path: PathBuf, at: f64) {
        let generation = match target {
            PreviewTarget::Source => self.source_generation.fetch_add(1, Ordering::AcqRel) + 1,
            PreviewTarget::Timeline => self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1,
        };
        let _ = self.frame_requests.send(FrameRequest { target, path, at, generation });
    }

    fn seek_timeline(&mut self) {
        if self.playing { self.stop_playback(); }
        let clip = self.clips.iter().find(|clip| clip.track == 0 && self.playhead >= clip.start && self.playhead <= clip.end()).cloned();
        if let Some(clip) = clip {
            if let Some(asset) = self.media.iter().find(|asset| asset.id == clip.media_id) {
                self.request_frame(PreviewTarget::Timeline, asset.path.clone(), clip.source_in + self.playhead - clip.start);
            }
        } else {
            self.timeline_texture = None;
            self.timeline_generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn choose_media(&self) {
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let paths = rfd::FileDialog::new()
                .add_filter("Видео и аудио", &["mp4", "mov", "mkv", "webm", "avi", "mpeg", "mpg", "mp3", "wav", "flac", "aac", "m4a", "ogg"])
                .pick_files();
            if let Some(paths) = paths { let _ = tx.send(AppEvent::Files(paths)); }
            wake_gui(&repaint);
        });
    }

    fn probe_paths(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            if self.media.iter().any(|asset| asset.path == path) { continue; }
            let id = self.next_id;
            self.next_id += 1;
            let tx = self.events_tx.clone();
            let repaint = self.repaint_context.clone();
            thread::spawn(move || {
                let _ = tx.send(AppEvent::Probed(media::probe(id, path)));
                wake_gui(&repaint);
            });
        }
        self.status = "Анализируем медиа через ffprobe…".into();
    }

    fn choose_export(&self) {
        if self.exporting { return; }
        let clips = self.clips.clone();
        let assets = self.media.clone();
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let path = rfd::FileDialog::new().add_filter("Видео MP4", &["mp4"]).set_file_name("kadrix-export.mp4").save_file();
            let Some(path) = path else { return; };
            let _ = tx.send(AppEvent::ExportStarted);
            wake_gui(&repaint);
            let result = media::render_mp4(&clips, &assets, &path);
            let _ = tx.send(AppEvent::ExportFinished(result));
            wake_gui(&repaint);
        });
    }

    fn start_update(&mut self) {
        self.updating = true;
        self.status = "Проверяем обновления…".into();
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let _ = tx.send(AppEvent::UpdateFinished(check_update_and_build()));
            wake_gui(&repaint);
        });
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (space, split_s, split_b, delete, undo, redo, zoom_in, zoom_out) = ctx.input(|input| {
            let command = input.modifiers.ctrl || input.modifiers.command;
            (input.key_pressed(egui::Key::Space), input.key_pressed(egui::Key::S) && !command,
             input.key_pressed(egui::Key::B) && !command, input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace),
             input.key_pressed(egui::Key::Z) && command && !input.modifiers.shift,
             input.key_pressed(egui::Key::Z) && command && input.modifiers.shift,
             input.key_pressed(egui::Key::Plus) || input.key_pressed(egui::Key::Equals), input.key_pressed(egui::Key::Minus))
        });
        if space { self.toggle_playback(); }
        if split_s || split_b { self.split_selected(); }
        if delete { self.delete_selected(); }
        if undo { self.undo(); }
        if redo { self.redo(); }
        if zoom_in { self.zoom = (self.zoom * 1.15).min(4.0); }
        if zoom_out { self.zoom = (self.zoom / 1.15).max(0.35); }
    }

    fn remember_edit(&mut self) {
        self.undo_stack.push((self.clips.clone(), self.selected_clip));
        if self.undo_stack.len() > 80 { self.undo_stack.remove(0); }
        self.redo_stack.clear();
    }

    fn split_selected(&mut self) {
        let Some(id) = self.selected_clip else { return; };
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else { return; };
        let clip = self.clips[index].clone();
        let local = self.playhead - clip.start;
        if local < 0.05 || local > clip.duration - 0.05 { self.status = "Курсор должен находиться внутри выбранного клипа.".into(); return; }
        self.remember_edit();
        self.clips[index].duration = local;
        let mut right = clip;
        right.id = self.next_id;
        self.next_id += 1;
        right.start = self.playhead;
        right.source_in += local;
        right.duration -= local;
        self.selected_clip = Some(right.id);
        self.clips.push(right);
        self.status = "Клип разделён.".into();
        self.seek_timeline();
    }

    fn delete_selected(&mut self) {
        let Some(id) = self.selected_clip else { return; };
        if let Some(index) = self.clips.iter().position(|clip| clip.id == id) {
            self.remember_edit();
            self.clips.remove(index);
            self.selected_clip = None;
            self.status = "Клип удалён.".into();
            self.seek_timeline();
        }
    }

    fn undo(&mut self) {
        if let Some(previous) = self.undo_stack.pop() {
            self.redo_stack.push((self.clips.clone(), self.selected_clip));
            (self.clips, self.selected_clip) = previous;
            self.seek_timeline();
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push((self.clips.clone(), self.selected_clip));
            (self.clips, self.selected_clip) = next;
            self.seek_timeline();
        }
    }

    fn toggle_playback(&mut self) {
        if self.playing { self.stop_playback(); } else {
            self.playing = true;
            self.last_tick = Instant::now();
            self.playback_clip = None;
            self.start_playback_for_cursor();
        }
    }

    fn advance_playback(&mut self) {
        let now = Instant::now();
        if self.playing {
            self.playhead += now.duration_since(self.last_tick).as_secs_f64();
            if self.playhead > self.timeline_offset + 35.0 { self.timeline_offset = self.playhead - 30.0; }
            let clip_id = self.clips.iter()
                .find(|clip| clip.track == 0 && self.playhead >= clip.start && self.playhead < clip.end())
                .or_else(|| self.clips.iter().find(|clip| Some(clip.id) == self.selected_clip && clip.track > 0 && self.playhead >= clip.start && self.playhead < clip.end()))
                .map(|clip| clip.id);
            if clip_id != self.playback_clip { self.start_playback_for_cursor(); }
            if clip_id.is_none() && self.playback_clip.is_none() && self.playhead > self.timeline_duration() { self.stop_playback(); }
        }
        self.last_tick = now;
    }

    fn timeline_duration(&self) -> f64 { self.clips.iter().filter(|clip| clip.track == 0).map(Clip::end).fold(0.0, f64::max) }

    fn start_playback_for_cursor(&mut self) {
        let clip = self.clips.iter()
            .find(|clip| clip.track == 0 && self.playhead >= clip.start && self.playhead < clip.end())
            .or_else(|| self.clips.iter().find(|clip| Some(clip.id) == self.selected_clip && clip.track > 0 && self.playhead >= clip.start && self.playhead < clip.end()))
            .cloned();
        let Some(clip) = clip else { self.stop_playback_streams(); self.playback_clip = None; return; };
        if self.playback_clip == Some(clip.id) { return; }
        self.stop_playback_streams();
        let Some(asset) = self.media.iter().find(|asset| asset.id == clip.media_id).cloned() else { return; };
        let source_at = clip.source_in + (self.playhead - clip.start);
        let generation = self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let stopped = Arc::new(AtomicBool::new(false));
        self.playback_stop = Some(stopped.clone());
        if asset.has_video {
            let _ = media::start_playback_decoder(asset.path.clone(), source_at, stopped, self.frame_tx.clone(), generation, self.repaint_waker());
        } else {
            self.timeline_generation.fetch_add(1, Ordering::AcqRel);
            self.timeline_texture = None;
        }
        if asset.has_audio {
            let seek = format!("{source_at:.3}");
            match Command::new("ffplay").args(["-nodisp", "-autoexit", "-loglevel", "error", "-ss", &seek, "-af", &format!("volume={:.3}", clip.volume)])
                .arg(&asset.path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                Ok(child) => self.audio_player = Some(child),
                Err(error) => self.status = format!("Видео запущено; аудио недоступно (ffplay): {error}"),
            }
        }
        self.playback_clip = Some(clip.id);
    }

    fn repaint_waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let context = self.repaint_context.clone();
        Arc::new(move || { if let Some(context) = &context { context.request_repaint(); } })
    }

    fn stop_playback_streams(&mut self) {
        if let Some(stop) = self.playback_stop.take() { stop.store(true, Ordering::Release); }
        if let Some(mut child) = self.audio_player.take() { let _ = child.kill(); let _ = child.wait(); }
    }

    fn stop_playback(&mut self) {
        self.playing = false;
        self.playback_clip = None;
        self.stop_playback_streams();
    }
}

fn contain_rect(bounds: Rect, aspect: f32) -> Rect {
    let mut size = bounds.size();
    if size.x / size.y > aspect { size.x = size.y * aspect; }
    else { size.y = size.x / aspect; }
    Rect::from_center_size(bounds.center(), size)
}

fn asset_has_video(assets: &[Media], id: u64) -> bool {
    assets.iter().find(|asset| asset.id == id).map(|asset| asset.has_video).unwrap_or(false)
}

fn wake_gui(context: &Option<egui::Context>) {
    if let Some(context) = context { context.request_repaint(); }
}

fn set_texture(ctx: &egui::Context, slot: &mut Option<egui::TextureHandle>, name: &str, image: egui::ColorImage) {
    if let Some(texture) = slot { texture.set(image, egui::TextureOptions::LINEAR); }
    else { *slot = Some(ctx.load_texture(name, image, egui::TextureOptions::LINEAR)); }
}

fn format_timecode(seconds: f64) -> String {
    let frames = (seconds.max(0.0) * 24.0).floor() as u64;
    format!("{:02}:{:02}:{:02}:{:02}", frames / 86_400, (frames / 1_440) % 60, (frames / 24) % 60, frames % 24)
}

fn main() -> eframe::Result<()> {
    let mut options = eframe::NativeOptions::default();
    options.viewport = options.viewport.with_inner_size([1440.0, 900.0]).with_min_inner_size([960.0, 640.0]);
    eframe::run_native("KadrixStudio", options, Box::new(|cc| {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(29, 32, 37);
        visuals.window_fill = Color32::from_rgb(29, 32, 37);
        visuals.extreme_bg_color = Color32::from_rgb(18, 20, 23);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(43, 47, 53);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(56, 65, 71);
        visuals.widgets.active.bg_fill = Color32::from_rgb(46, 112, 101);
        cc.egui_ctx.set_visuals(visuals);
        Ok(Box::new(KadrixApp::default()))
    }))
}

fn check_update_and_build() -> Result<String, String> {
    let root = env!("CARGO_MANIFEST_DIR");
    let fetch = run(root, "git", &["fetch", "origin"])?;
    ensure_success("git fetch origin", &fetch)?;
    let branch = output_text(run(root, "git", &["branch", "--show-current"])?)?;
    if branch.is_empty() { return Err("не удалось определить текущую Git-ветку".into()); }
    let upstream_result = run(root, "git", &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])?;
    let has_upstream = upstream_result.status.success();
    let upstream = if has_upstream { output_text(upstream_result)? } else { format!("origin/{branch}") };
    let remote = run(root, "git", &["rev-parse", "--verify", &upstream])?;
    if !remote.status.success() { return Err(format!("ветка {upstream} не найдена")); }
    let ahead = output_text(run(root, "git", &["rev-list", "--count", &format!("HEAD..{upstream}")])?)?.parse::<u64>().map_err(|e| e.to_string())?;
    if ahead == 0 { return Ok("Обновлений нет.".into()); }
    let ancestry = run(root, "git", &["merge-base", "--is-ancestor", "HEAD", &upstream])?;
    if !ancestry.status.success() { return Err("Ветки разошлись; pull остановлен во избежание потери изменений.".into()); }
    let pull = if has_upstream { run(root, "git", &["pull", "--ff-only"])? } else { run(root, "git", &["pull", "--ff-only", "origin", &branch])? };
    ensure_success("git pull", &pull)?;
    let build = run(root, "cargo", &["build", "--release"])?;
    ensure_success("cargo build --release", &build)?;
    Ok(format!("Получено обновлений: {ahead}. Сборка готова; перезапустите программу."))
}

fn run(directory: &str, program: &str, args: &[&str]) -> Result<Output, String> {
    Command::new(program).args(args).current_dir(directory).output().map_err(|error| format!("не удалось запустить {program}: {error}"))
}

fn ensure_success(description: &str, output: &Output) -> Result<(), String> {
    if output.status.success() { return Ok(()); }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let details = if stderr.is_empty() { stdout } else { stderr };
    Err(if details.is_empty() { format!("{description} завершилась с кодом {}", output.status) } else { format!("{description}: {details}") })
}

fn output_text(output: Output) -> Result<String, String> {
    if !output.status.success() { return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()); }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
