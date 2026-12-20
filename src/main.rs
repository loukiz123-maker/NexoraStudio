mod media;

use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;
use media::{Clip, ColorGrade, Frame, FrameRequest, Media, PreviewTarget, FRAME_HEIGHT, FRAME_WIDTH};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Workspace { Media, Cut, Edit, Color, Audio, Deliver }

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppScreen { Hub, Studio }

#[derive(Clone, Copy, PartialEq, Eq)]
enum HubPage { All, Installed, Updates, Store, Settings }

impl HubPage {
    const ALL: [(Self, &'static str, &'static str); 5] = [
        (Self::All, icons::SQUARES_FOUR, "Все программы"),
        (Self::Installed, icons::CHECK_CIRCLE, "Установленные"),
        (Self::Updates, icons::ARROW_CIRCLE_UP, "Обновления"),
        (Self::Store, icons::STOREFRONT, "Магазин / плагины"),
        (Self::Settings, icons::GEAR, "Настройки"),
    ];
}

#[derive(Clone, Copy)]
struct HubModule {
    title: &'static str,
    subtitle: &'static str,
    description: &'static str,
    icon: &'static str,
    workspace: Workspace,
}

const HUB_MODULES: [HubModule; 5] = [
    HubModule { title: "KadrixStudio Pro", subtitle: "ВИДЕОМОНТАЖ · ВСТРОЕН", description: "Таймлайн, монтаж клипов, титры и экспорт через FFmpeg.", icon: icons::FILM_STRIP, workspace: Workspace::Edit },
    HubModule { title: "Media Library", subtitle: "МЕДИА · ВСТРОЕН", description: "Импорт и организация видео и аудио из файлов на диске.", icon: icons::FOLDER_NOTCH_OPEN, workspace: Workspace::Media },
    HubModule { title: "Color Studio", subtitle: "ЦВЕТОКОРРЕКЦИЯ · ВСТРОЕН", description: "Lift / Gamma / Gain, яркость, контраст и насыщенность.", icon: icons::PALETTE, workspace: Workspace::Color },
    HubModule { title: "Audio Studio", subtitle: "ЗВУК · ВСТРОЕН", description: "Настройка уровня звука клипов и прослушивание монтажа.", icon: icons::WAVEFORM, workspace: Workspace::Audio },
    HubModule { title: "Deliver", subtitle: "ЭКСПОРТ · ВСТРОЕН", description: "Сборка MP4 через системный FFmpeg, H.264 и AAC.", icon: icons::EXPORT, workspace: Workspace::Deliver },
];

impl Workspace {
    const ALL: [(Self, &'static str, &'static str); 6] = [
        (Self::Media, icons::FOLDER_NOTCH_OPEN, "MEDIA"),
        (Self::Cut, icons::SCISSORS, "CUT"),
        (Self::Edit, icons::FILM_STRIP, "EDIT"),
        (Self::Color, icons::PALETTE, "COLOR"),
        (Self::Audio, icons::WAVEFORM, "AUDIO"),
        (Self::Deliver, icons::EXPORT, "DELIVER"),
    ];
}

#[derive(Clone, Serialize, Deserialize)]
struct TimelineMarker {
    at: f64,
    label: String,
    color: [u8; 3],
}

#[derive(Serialize, Deserialize)]
struct ProjectDocument {
    version: u32,
    name: String,
    media: Vec<Media>,
    clips: Vec<Clip>,
    #[serde(default)]
    markers: Vec<TimelineMarker>,
    playhead: f64,
}

enum AppEvent {
    Files(Vec<PathBuf>),
    Probed(Result<Media, String>),
    ProjectLoaded(Result<ProjectDocument, String>),
    ProjectSaved(Result<String, String>),
    ExportStarted,
    ExportFinished(Result<String, String>),
    PollResult(Result<bool, String>),
    UpdateFinished(Result<bool, String>),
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
    markers: Vec<TimelineMarker>,
    selected_media: Option<u64>,
    selected_clip: Option<u64>,
    source_texture: Option<egui::TextureHandle>,
    timeline_texture: Option<egui::TextureHandle>,
    brand_icon: Option<egui::TextureHandle>,
    next_id: u64,
    status: String,
    screen: AppScreen,
    hub_page: HubPage,
    workspace: Workspace,
    playing: bool,
    last_tick: Instant,
    playhead: f64,
    playback_clip: Option<u64>,
    playback_stop: Option<Arc<AtomicBool>>,
    audio_player: Option<Child>,
    exporting: bool,
    updating: bool,
    update_available: bool,
    polling_started: bool,
    poll_stop: Arc<AtomicBool>,
    restart_requested: bool,
    snapping: bool,
    zoom: f32,
    timeline_offset: f64,
    drag: Option<DragState>,
    media_drag: Option<u64>,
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
            source_generation, timeline_generation, media: Vec::new(), clips: Vec::new(), markers: Vec::new(),
            selected_media: None, selected_clip: None, source_texture: None, timeline_texture: None, brand_icon: None,
            next_id: 1, status: "Импортируйте медиафайлы или перетащите их в окно.".into(),
            screen: AppScreen::Hub, hub_page: HubPage::All, workspace: Workspace::Edit, playing: false, last_tick: Instant::now(), playhead: 0.0,
            playback_clip: None, playback_stop: None, audio_player: None, exporting: false,
            updating: false, update_available: false, polling_started: false, poll_stop: Arc::new(AtomicBool::new(false)),
            restart_requested: false, snapping: true, zoom: 1.0, timeline_offset: 0.0, drag: None, media_drag: None, undo_stack: Vec::new(), redo_stack: Vec::new(),
            project_name: "Новый проект".into(),
        }
    }
}

impl eframe::App for KadrixApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.repaint_context = Some(ctx.clone());
        if !self.polling_started { self.start_update_poll(ctx); }
        if !self.frame_worker_started {
            if let Some(requests) = self.frame_request_rx.take() {
                let repaint = ctx.clone();
                let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || repaint.request_repaint());
                media::start_frame_worker(requests, self.frame_tx.clone(), self.source_generation.clone(), self.timeline_generation.clone(), wake);
                self.frame_worker_started = true;
            }
        }
        self.receive_events(ctx);
        if self.restart_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let dropped = ctx.input(|input| input.raw.dropped_files.iter().filter_map(|file| file.path.clone()).collect::<Vec<_>>());
        if !dropped.is_empty() {
            if self.screen == AppScreen::Hub { self.open_studio(Workspace::Media); }
            self.probe_paths(dropped);
        }
        if self.screen == AppScreen::Hub {
            self.draw_hub(ctx);
            if self.updating { ctx.request_repaint_after(std::time::Duration::from_millis(100)); }
            return;
        }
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
    fn drop(&mut self) {
        self.stop_playback();
        self.poll_stop.store(true, Ordering::Release);
    }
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
                        let clip = Clip { id: self.next_id, media_id: asset.id, track, start, source_in: 0.0, duration: asset.duration, volume: 1.0, scale: 1.0, brightness: 0.0, contrast: 1.0, saturation: 1.0, lift: [0.0; 3], gamma: [0.0; 3], gain: [0.0; 3], title: String::new(), title_size: 64 };
                        self.next_id += 1;
                        self.selected_media = Some(asset.id);
                        self.selected_clip = Some(clip.id);
                        self.status = format!("Добавлено: {} · {:.1} сек", asset.name(), asset.duration);
                        let id = asset.id;
                        let path = asset.path.clone();
                        self.media.push(asset);
                        self.clips.push(clip.clone());
                        if asset_has_video(&self.media, id) {
                            self.request_frame(PreviewTarget::Source, path.clone(), 0.0, None);
                            if track == 0 { self.request_frame(PreviewTarget::Timeline, path, 0.0, Some(ColorGrade::from_clip(&clip))); }
                        } else {
                            self.source_texture = None;
                            self.source_generation.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                    Err(error) => self.status = error,
                },
                AppEvent::ProjectLoaded(result) => match result {
                    Ok(project) => {
                        if !(1..=2).contains(&project.version) { self.status = "Версия файла проекта не поддерживается.".into(); }
                        else if project.media.iter().any(|asset| !asset.path.exists()) { self.status = "Некоторые исходные файлы проекта не найдены. Переместите медиа на прежние пути.".into(); }
                        else {
                            self.stop_playback();
                            self.project_name = project.name;
                            self.media = project.media;
                            self.clips = project.clips;
                            self.markers = project.markers;
                            self.next_id = self.media.iter().map(|asset| asset.id).chain(self.clips.iter().map(|clip| clip.id)).max().unwrap_or(0).saturating_add(1);
                            self.playhead = project.playhead.max(0.0);
                            self.selected_media = self.media.first().map(|asset| asset.id);
                            self.selected_clip = self.clips.iter().find(|clip| clip.track == 0).map(|clip| clip.id);
                            if let Some(asset) = self.media.first() { self.request_frame(PreviewTarget::Source, asset.path.clone(), 0.0, None); }
                            self.seek_timeline();
                            self.status = "Проект загружен.".into();
                        }
                    }
                    Err(error) => self.status = format!("Не удалось открыть проект: {error}"),
                },
                AppEvent::ProjectSaved(result) => self.status = result.unwrap_or_else(|error| format!("Ошибка сохранения: {error}")),
                AppEvent::ExportStarted => { self.exporting = true; self.status = "Рендер MP4 выполняется в фоне…".into(); }
                AppEvent::ExportFinished(result) => {
                    self.exporting = false;
                    self.status = result.unwrap_or_else(|error| format!("Ошибка экспорта: {error}"));
                }
                AppEvent::PollResult(result) => match result {
                    Ok(available) => {
                        self.update_available = available;
                        if available { self.status = "На GitHub доступно обновление.".into(); }
                    }
                    Err(error) => self.status = format!("Проверка обновлений: {error}"),
                },
                AppEvent::UpdateFinished(result) => {
                    self.updating = false;
                    match result {
                        Ok(true) => { self.status = "Сборка готова. Перезапускаемся…".into(); self.restart_requested = true; }
                        Ok(false) => { self.update_available = false; self.status = "Обновлений нет.".into(); }
                        Err(error) => self.status = format!("Ошибка обновления: {error}"),
                    }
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

    fn draw_hub(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("hub_header").show(ctx, |ui| {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if let Some(icon) = &self.brand_icon {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                    ui.painter().image(icon.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("KADRIX HUB").size(21.0).strong().color(Color32::from_rgb(106, 211, 235)));
                    ui.label(egui::RichText::new("CREATIVE DESKTOP · Arch Linux").size(10.0).color(Color32::from_gray(145)));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.updating { ui.spinner(); }
                    let update_text = if self.update_available { format!("{} Обновить KadrixStudio", icons::ARROW_CIRCLE_UP) }
                        else if self.updating { "Скачивание и установка…".into() }
                        else { format!("{} Проверить обновления", icons::ARROWS_CLOCKWISE) };
                    let mut update_button = egui::Button::new(update_text);
                    if self.update_available { update_button = update_button.fill(Color32::from_rgb(130, 57, 43)); }
                    if ui.add_enabled(!self.updating, update_button).clicked() {
                        if self.update_available { self.start_update(); } else { self.check_updates_now(); }
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Версия 0.1.0").size(11.0).color(Color32::from_gray(155)));
                });
            });
            ui.add_space(10.0);
        });

        egui::SidePanel::left("hub_navigation").resizable(false).exact_width(226.0).show(ctx, |ui| {
            ui.add_space(18.0);
            ui.label(egui::RichText::new("БИБЛИОТЕКА").size(10.0).strong().color(Color32::from_gray(125)));
            ui.add_space(8.0);
            for (page, icon, label) in HubPage::ALL {
                let selected = self.hub_page == page;
                let text = egui::RichText::new(format!("{icon}   {label}")).size(13.0).color(if selected { Color32::WHITE } else { Color32::from_gray(180) });
                let button = egui::Button::new(text).fill(if selected { Color32::from_rgb(37, 66, 78) } else { Color32::TRANSPARENT })
                    .stroke(if selected { Stroke::new(1.0, Color32::from_rgb(69, 156, 177)) } else { Stroke::NONE });
                if ui.add_sized([ui.available_width(), 40.0], button).clicked() { self.hub_page = page; }
                ui.add_space(3.0);
            }
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                ui.separator();
                ui.label(egui::RichText::new("KadrixStudio · native edition").size(10.0).color(Color32::from_gray(125)));
                ui.label(egui::RichText::new("FFmpeg engine detected at runtime").size(9.0).color(Color32::from_gray(105)));
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(14.0);
                match self.hub_page {
                    HubPage::All | HubPage::Installed => {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(egui::RichText::new(if self.hub_page == HubPage::All { "Творческая среда Kadrix" } else { "Установленные модули" }).size(24.0).strong());
                                ui.label(egui::RichText::new("Ваши инструменты для монтажа — в одном рабочем пространстве.").color(Color32::from_gray(155)));
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button(format!("{} Запустить Studio", icons::PLAY)).clicked() { self.open_studio(Workspace::Edit); }
                            });
                        });
                        ui.add_space(16.0);
                        egui::Frame::new().fill(Color32::from_rgb(28, 53, 69)).stroke(Stroke::new(1.0, Color32::from_rgb(55, 111, 139)))
                            .corner_radius(egui::CornerRadius::same(16)).inner_margin(20.0).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new("KADRIXSTUDIO PRO").size(11.0).strong().color(Color32::from_rgb(100, 218, 238)));
                                        ui.add_space(4.0);
                                        ui.label(egui::RichText::new("Создавайте. Собирайте. Выпускайте.").size(24.0).strong());
                                        ui.label("Нативный монтаж, цвет и экспорт через системный FFmpeg.");
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.add_sized([164.0, 42.0], egui::Button::new(format!("{} Открыть проект", icons::ARROW_RIGHT))).clicked() { self.open_studio(Workspace::Edit); }
                                    });
                                });
                            });
                        ui.add_space(18.0);
                        ui.label(egui::RichText::new("ВСТРОЕННЫЕ ИНСТРУМЕНТЫ").size(11.0).strong().color(Color32::from_gray(145)));
                        ui.add_space(8.0);
                        let mut launch = None;
                        ui.columns(2, |columns| {
                            for (index, module) in HUB_MODULES.iter().copied().enumerate() {
                                if draw_hub_module_card(&mut columns[index % 2], module) { launch = Some(module.workspace); }
                            }
                        });
                        if let Some(workspace) = launch { self.open_studio(workspace); }
                    }
                    HubPage::Updates => {
                        ui.label(egui::RichText::new("Обновления").size(25.0).strong());
                        ui.label("Kadrix Hub проверяет доступную Git-ветку проекта в фоне.");
                        ui.add_space(16.0);
                        egui::Frame::new().fill(Color32::from_rgb(33, 38, 45)).corner_radius(egui::CornerRadius::same(12)).inner_margin(18.0).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(icons::ARROW_CIRCLE_UP).size(28.0).color(Color32::from_rgb(99, 205, 225)));
                                ui.vertical(|ui| {
                                    ui.label(egui::RichText::new("KadrixStudio · 0.1.0").strong());
                                    if self.updating { ui.label("Получение изменений и сборка релиза в фоне…"); }
                                    else if self.update_available { ui.label(egui::RichText::new("Доступна новая версия из upstream Git.").color(Color32::from_rgb(250, 178, 99))); }
                                    else { ui.label("Обновления не обнаружены при последней проверке."); }
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let label = if self.update_available { "Обновить сейчас" } else { "Проверить сейчас" };
                                    if ui.add_enabled(!self.updating, egui::Button::new(label)).clicked() {
                                        if self.update_available { self.start_update(); } else { self.check_updates_now(); }
                                    }
                                });
                            });
                            if self.updating { ui.add_space(10.0); ui.add(egui::ProgressBar::new(0.0).animate(true).text("Git fetch / cargo build")); }
                        });
                        ui.add_space(10.0);
                        ui.label(egui::RichText::new(&self.status).color(Color32::from_gray(150)));
                    }
                    HubPage::Store => {
                        ui.label(egui::RichText::new("Магазин и плагины").size(25.0).strong());
                        ui.label("Каталог доступных компонентов для Kadrix.");
                        ui.add_space(16.0);
                        egui::Frame::new().fill(Color32::from_rgb(32, 37, 44)).corner_radius(egui::CornerRadius::same(14)).inner_margin(22.0).show(ui, |ui| {
                            ui.label(egui::RichText::new("Пока нет опубликованных отдельных установщиков модулей").size(17.0).strong());
                            ui.add_space(6.0);
                            ui.label("Встроенные монтаж, цветокоррекция, аудио-инспектор и экспорт доступны во вкладке «Установленные». Отдельные Photo, Recorder, Converter, LUT/SFX и transition-пакеты не скачиваются, пока для них нет проверяемых релизов и реальных файлов.");
                            ui.add_space(10.0);
                            ui.label(egui::RichText::new("Никаких фиктивных загрузок: каталог появится вместе с опубликованными пакетами.").color(Color32::from_rgb(110, 199, 211)));
                        });
                    }
                    HubPage::Settings => {
                        ui.label(egui::RichText::new("Настройки Kadrix Hub").size(25.0).strong());
                        ui.add_space(12.0);
                        egui::Frame::new().fill(Color32::from_rgb(32, 37, 44)).corner_radius(egui::CornerRadius::same(14)).inner_margin(20.0).show(ui, |ui| {
                            ui.label(egui::RichText::new("Обновления").strong());
                            ui.label("Проверка Git upstream работает в фоне с интервалом около 15 секунд.");
                            ui.add_space(10.0);
                            if ui.button(format!("{} Проверить обновления", icons::ARROWS_CLOCKWISE)).clicked() { self.check_updates_now(); }
                            ui.separator();
                            ui.label(egui::RichText::new("Среда").strong());
                            ui.label(format!("Рабочая копия: {}", env!("CARGO_MANIFEST_DIR")));
                            ui.label("Видео и аудио функции используют установленные в системе FFmpeg, ffprobe и ffplay.");
                        });
                    }
                }
                ui.add_space(24.0);
            });
        });
    }

    fn open_studio(&mut self, workspace: Workspace) {
        self.workspace = workspace;
        self.screen = AppScreen::Studio;
    }

    fn draw_toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if let Some(icon) = &self.brand_icon {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                    ui.painter().image(icon.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                if ui.small_button(format!("{} Hub", icons::SQUARES_FOUR)).on_hover_text("Вернуться в Kadrix Hub").clicked() {
                    self.stop_playback();
                    self.screen = AppScreen::Hub;
                }
                ui.label(egui::RichText::new("KADRIX STUDIO").size(16.0).strong().color(Color32::from_rgb(100, 195, 173)));
                ui.separator();
                ui.label(&self.project_name);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let refresh_label = if self.update_available {
                        format!("{} Доступно обновление! Обновить сейчас", icons::ARROWS_CLOCKWISE)
                    } else if self.updating {
                        format!("{} Скачивание и сборка…", icons::ARROWS_CLOCKWISE)
                    } else {
                        format!("{} Проверить обновления", icons::ARROWS_CLOCKWISE)
                    };
                    let mut refresh_button = egui::Button::new(refresh_label);
                    if self.update_available { refresh_button = refresh_button.fill(Color32::from_rgb(38, 126, 93)); }
                    let refresh = ui.add_enabled(!self.updating, refresh_button);
                    if refresh.clicked() {
                        if self.update_available { self.start_update(); } else { self.check_updates_now(); }
                    }
                    let export = ui.add_enabled(!self.exporting && !self.clips.is_empty(), egui::Button::new(format!("{} Экспорт MP4", icons::EXPORT)));
                    if export.clicked() { self.choose_export(); }
                    if ui.button(format!("{} Сохранить проект", icons::FLOPPY_DISK)).clicked() { self.save_project(); }
                    if ui.button(format!("{} Открыть проект", icons::FOLDER_NOTCH_OPEN)).clicked() { self.open_project(); }
                    let import = ui.button(format!("{} Импорт файлов", icons::FOLDER_OPEN));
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
                for (workspace, glyph, label) in Workspace::ALL {
                    let selected = self.workspace == workspace;
                    let button = egui::Button::new(egui::RichText::new(format!("{glyph}  {label}")).strong().size(12.0));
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
                    if ui.small_button(format!("{} Папка", icons::FOLDER_OPEN)).clicked() { self.choose_media(); }
                });
            });
            ui.label(egui::RichText::new(format!("{} ФАЙЛОВ", self.media.len())).size(10.0).color(Color32::from_gray(145)));
            if ui.ctx().input(|input| !input.raw.hovered_files.is_empty()) {
                ui.colored_label(Color32::from_rgb(97, 209, 231), "Отпустите, чтобы импортировать файлы");
            }
            ui.separator();
            if self.media.is_empty() {
                ui.label("Здесь появятся импортированные видео и аудио.");
                ui.add_space(8.0);
                ui.label("Перетащите файлы в окно или нажмите «Добавить». ");
            }
            let assets: Vec<(u64, String, String)> = self.media.iter().map(|asset| {
                let kind = if asset.has_video { format!("Видео · {}×{}", asset.width, asset.height) } else { "Аудио".into() };
                let glyph = if asset.has_video { icons::FILM_SLATE } else { icons::MUSIC_NOTES };
                (asset.id, format!("{glyph}  {}", asset.name()), kind)
            }).collect();
            for (id, name, detail) in assets {
                let selected = self.selected_media == Some(id);
                let (row, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::click_and_drag());
                if selected || response.hovered() {
                    ui.painter().rect_filled(row, 3.0, if selected { Color32::from_rgb(42, 69, 79) } else { Color32::from_gray(42) });
                }
                ui.painter().text(row.left_center() + Vec2::new(7.0, 0.0), Align2::LEFT_CENTER, &name, FontId::proportional(12.0), Color32::from_gray(225));
                if response.clicked() {
                    self.selected_media = Some(id);
                    if let Some(asset) = self.media.iter().find(|asset| asset.id == id) {
                        let path = asset.path.clone();
                        let has_video = asset.has_video;
                        if has_video { self.request_frame(PreviewTarget::Source, path, 0.0, None); }
                        else { self.source_texture = None; self.source_generation.fetch_add(1, Ordering::AcqRel); }
                    }
                }
                if response.drag_started() {
                    self.media_drag = Some(id);
                    self.status = format!("Перетащите {} на нужную дорожку таймлайна.", name);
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
                ui.label("Lift / Gamma / Gain");
                ui.horizontal(|ui| {
                    let mut lift = self.clips[index].lift;
                    if color_wheel_widget(ui, "Lift", &mut lift) { self.remember_edit(); self.clips[index].lift = lift; self.seek_timeline(); }
                    let mut gamma = self.clips[index].gamma;
                    if color_wheel_widget(ui, "Gamma", &mut gamma) { self.remember_edit(); self.clips[index].gamma = gamma; self.seek_timeline(); }
                    let mut gain = self.clips[index].gain;
                    if color_wheel_widget(ui, "Gain", &mut gain) { self.remember_edit(); self.clips[index].gain = gain; self.seek_timeline(); }
                });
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
                ui.separator();
                ui.label("Текстовый титр");
                let mut title = self.clips[index].title.clone();
                if ui.text_edit_singleline(&mut title).changed() {
                    self.remember_edit();
                    self.clips[index].title = title;
                    self.seek_timeline();
                }
                let mut title_size = self.clips[index].title_size as f32;
                if ui.add(egui::Slider::new(&mut title_size, 16.0..=120.0).text("Размер титра")).changed() {
                    self.remember_edit();
                    self.clips[index].title_size = title_size as u32;
                    self.seek_timeline();
                }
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
            self.seek_timeline();
        }
    }

    fn draw_editor(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("{}  ·  {} клипов", self.project_name, self.clips.len()));
                ui.separator();
                if ui.button(format!("{}", icons::STOP)).on_hover_text("В начало").clicked() { self.stop_playback(); self.playhead = 0.0; self.timeline_offset = 0.0; self.seek_timeline(); }
                let play_icon = if self.playing { icons::PAUSE } else { icons::PLAY };
                if ui.button(play_icon).on_hover_text(if self.playing { "Пауза" } else { "Воспроизвести" }).clicked() { self.toggle_playback(); }
                if ui.button(icons::SKIP_BACK).on_hover_text("Кадр назад").clicked() { self.playhead = (self.playhead - 1.0 / 24.0).max(0.0); self.seek_timeline(); }
                if ui.button(icons::SKIP_FORWARD).on_hover_text("Кадр вперёд").clicked() { self.playhead += 1.0 / 24.0; self.seek_timeline(); }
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
            let timeline_title = self.clips.iter().find(|clip| clip.track == 0 && self.playhead >= clip.start && self.playhead < clip.end())
                .filter(|clip| !clip.title.trim().is_empty()).map(|clip| (clip.title.clone(), clip.title_size));
            ui.horizontal(|ui| {
                let viewer_width = (ui.available_width() - 8.0) / 2.0;
                ui.allocate_ui_with_layout(Vec2::new(viewer_width, viewer_height), Layout::top_down(Align::Min), |ui| {
                    self.preview_panel(ui, "SOURCE", self.source_texture.as_ref(), "Выберите медиафайл для просмотра", None);
                });
                ui.allocate_ui_with_layout(Vec2::new(viewer_width, viewer_height), Layout::top_down(Align::Min), |ui| {
                    let title = timeline_title.as_ref().map(|(text, size)| (text.as_str(), *size));
                    self.preview_panel(ui, "TIMELINE", self.timeline_texture.as_ref(), "Добавьте видеоклип на таймлайн", title);
                });
            });
            ui.separator();
            self.timeline_panel(ui, timeline_height);
        });
    }

    fn preview_panel(&self, ui: &mut egui::Ui, title: &str, texture: Option<&egui::TextureHandle>, hint: &str, overlay: Option<(&str, u32)>) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(title).size(10.0).strong().color(Color32::from_gray(165)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| { ui.label("FFmpeg preview"); });
        });
        let height = (ui.available_height() - 20.0).max(100.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(13, 15, 18));
        if let Some(texture) = texture {
            let image_rect = contain_rect(rect, FRAME_WIDTH as f32 / FRAME_HEIGHT as f32);
            let painter = ui.painter();
            painter.image(texture.id(), image_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            if let Some((text, size)) = overlay.filter(|(text, _)| !text.trim().is_empty()) {
                let font = FontId::proportional(size as f32);
                let galley = painter.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE);
                let center = Pos2::new(image_rect.center().x, image_rect.bottom() - 32.0);
                let box_rect = Rect::from_center_size(center, galley.size() + Vec2::new(24.0, 12.0));
                painter.rect_filled(box_rect, 4.0, Color32::from_black_alpha(170));
                painter.text(center, Align2::CENTER_CENTER, text, font, Color32::WHITE);
            }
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
            if ui.small_button(format!("{} Разрезать", icons::SCISSORS)).clicked() { self.split_selected(); }
            if ui.small_button(format!("{} Ripple", icons::ARROW_FAT_DOWN)).on_hover_text("Удалить клип и схлопнуть зазор").clicked() { self.ripple_delete_selected(); }
            if ui.small_button(format!("{} Удалить", icons::TRASH)).clicked() { self.delete_selected(); }
            if ui.small_button("M Маркер").on_hover_text("Добавить маркер в позиции курсора").clicked() { self.add_marker(); }
            let snap = ui.selectable_label(self.snapping, icons::MAGNET).on_hover_text("Привязка к сетке · N");
            if snap.clicked() { self.snapping = !self.snapping; }
            if ui.small_button(icons::MAGNIFYING_GLASS_PLUS).on_hover_text("Увеличить таймлайн").clicked() { self.zoom = (self.zoom * 1.2).min(4.0); }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label("S/B разрез · Q/W ripple trim · N привязка · M маркер"));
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
        for marker in &self.markers {
            let x = left + (marker.at - self.timeline_offset) as f32 * pps;
            if x < left || x > rect.right() { continue; }
            let color = Color32::from_rgb(marker.color[0], marker.color[1], marker.color[2]);
            painter.line_segment([Pos2::new(x, rect.top() + 2.0), Pos2::new(x, rect.bottom())], Stroke::new(1.4, color));
            painter.circle_filled(Pos2::new(x, rect.top() + 3.0), 4.0, color);
            painter.text(Pos2::new(x + 5.0, rect.top() + 16.0), Align2::LEFT_CENTER, &marker.label, FontId::proportional(9.0), color);
        }
        for track in 0..2 {
            let y = rect.top() + ruler_h + track as f32 * lane_h;
            let lane = Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), lane_h));
            painter.rect_filled(lane, 0.0, if track == 0 { Color32::from_rgb(29, 33, 38) } else { Color32::from_rgb(26, 30, 34) });
            painter.text(Pos2::new(rect.left() + 10.0, y + lane_h * 0.5), Align2::LEFT_CENTER, if track == 0 { "V1" } else { "A1" }, FontId::proportional(11.0), Color32::from_gray(170));
        }
        let external_file_hovered = ui.ctx().input(|input| !input.raw.hovered_files.is_empty());
        if self.media_drag.is_some() || external_file_hovered {
            painter.rect_stroke(rect.shrink(1.0), 4.0, Stroke::new(2.0, Color32::from_rgb(76, 198, 226)), egui::StrokeKind::Inside);
            let hint = if self.media_drag.is_some() { "Отпустите на V1/A1 — клип будет добавлен в этой позиции" } else { "Отпустите файлы для импорта; они появятся в медиатеке и в конце таймлайна" };
            painter.text(Pos2::new(rect.center().x, rect.top() + ruler_h + 12.0), Align2::CENTER_CENTER, hint, FontId::proportional(11.0), Color32::from_rgb(115, 219, 242));
        }
        if let Some(media_id) = self.media_drag {
            let released_at = ui.ctx().input(|input| input.pointer.any_released().then(|| input.pointer.interact_pos()).flatten());
            if let Some(pointer) = released_at {
                if rect.contains(pointer) && pointer.x >= left && pointer.y >= rect.top() + ruler_h {
                    if let Some(asset) = self.media.iter().find(|asset| asset.id == media_id).cloned() {
                        let requested_track = if pointer.y >= rect.top() + ruler_h + lane_h { 1 } else { 0 };
                        let track = if asset.has_video { requested_track } else { 1 };
                        let mut start = (self.timeline_offset + ((pointer.x - left) / pps).max(0.0) as f64).max(0.0);
                        if self.snapping {
                            let target = self.clips.iter().flat_map(|clip| [clip.start, clip.end()])
                                .min_by(|a, b| (a - start).abs().total_cmp(&(b - start).abs()));
                            if let Some(target) = target { if (target - start).abs() < 0.12 { start = target; } }
                        }
                        self.remember_edit();
                        let clip_id = self.next_id;
                        self.next_id = self.next_id.saturating_add(1);
                        let clip = Clip { id: clip_id, media_id: asset.id, track, start, source_in: 0.0, duration: asset.duration, volume: 1.0, scale: 1.0, brightness: 0.0, contrast: 1.0, saturation: 1.0, lift: [0.0; 3], gamma: [0.0; 3], gain: [0.0; 3], title: String::new(), title_size: 64 };
                        self.clips.push(clip);
                        self.selected_media = Some(asset.id);
                        self.selected_clip = Some(clip_id);
                        self.status = format!("{} добавлен на дорожку {} в {:.2} сек.", asset.name(), if track == 0 { "V1" } else { "A1" }, start);
                        self.seek_timeline();
                    }
                }
                self.media_drag = None;
            }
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
                let mut moved_start = (drag.start + delta).max(0.0);
                if self.snapping && matches!(drag.mode, DragMode::Move) {
                    let mut targets = vec![0.0, self.playhead];
                    for other in self.clips.iter().filter(|clip| clip.id != drag.clip_id) { targets.extend([other.start, other.end()]); }
                    if let Some(target) = targets.into_iter().min_by(|a, b| (a - moved_start).abs().total_cmp(&(b - moved_start).abs())) {
                        if (target - moved_start).abs() < 0.12 { moved_start = target; }
                    }
                }
                if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == drag.clip_id) {
                    match drag.mode {
                        DragMode::Move => clip.start = moved_start,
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

    fn request_frame(&self, target: PreviewTarget, path: PathBuf, at: f64, grade: Option<ColorGrade>) {
        let generation = match target {
            PreviewTarget::Source => self.source_generation.fetch_add(1, Ordering::AcqRel) + 1,
            PreviewTarget::Timeline => self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1,
        };
        let _ = self.frame_requests.send(FrameRequest { target, path, at, generation, grade });
    }

    fn seek_timeline(&mut self) {
        if self.playing { self.stop_playback(); }
        let clip = self.clips.iter().find(|clip| clip.track == 0 && self.playhead >= clip.start && self.playhead <= clip.end()).cloned();
        if let Some(clip) = clip {
            if let Some(asset) = self.media.iter().find(|asset| asset.id == clip.media_id) {
                self.request_frame(PreviewTarget::Timeline, asset.path.clone(), clip.source_in + self.playhead - clip.start, Some(ColorGrade::from_clip(&clip)));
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

    fn save_project(&self) {
        let document = ProjectDocument { version: 2, name: self.project_name.clone(), media: self.media.clone(), clips: self.clips.clone(), markers: self.markers.clone(), playhead: self.playhead };
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            if let Some(path) = rfd::FileDialog::new().add_filter("Kadrix project", &["json"]).set_file_name("kadrix-project.json").save_file() {
                let result = serde_json::to_vec_pretty(&document)
                    .map_err(|error| error.to_string())
                    .and_then(|data| std::fs::write(&path, data).map(|_| format!("Проект сохранён: {}", path.display())).map_err(|error| error.to_string()));
                let _ = tx.send(AppEvent::ProjectSaved(result));
                wake_gui(&repaint);
            }
        });
    }

    fn open_project(&self) {
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            if let Some(path) = rfd::FileDialog::new().add_filter("Kadrix project", &["json"]).pick_file() {
                let result = std::fs::read(&path).map_err(|error| error.to_string())
                    .and_then(|data| serde_json::from_slice::<ProjectDocument>(&data).map_err(|error| error.to_string()));
                let _ = tx.send(AppEvent::ProjectLoaded(result));
                wake_gui(&repaint);
            }
        });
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

    fn start_update_poll(&mut self, ctx: &egui::Context) {
        self.polling_started = true;
        let tx = self.events_tx.clone();
        let repaint = ctx.clone();
        let stop = self.poll_stop.clone();
        thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let _ = tx.send(AppEvent::PollResult(check_for_updates()));
                repaint.request_repaint();
                for _ in 0..60 {
                    if stop.load(Ordering::Acquire) { return; }
                    thread::sleep(std::time::Duration::from_millis(250));
                }
            }
        });
    }

    fn check_updates_now(&mut self) {
        self.status = "Проверяем обновления…".into();
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let _ = tx.send(AppEvent::PollResult(check_for_updates()));
            wake_gui(&repaint);
        });
    }

    fn start_update(&mut self) {
        if self.updating { return; }
        self.updating = true;
        self.status = "Скачивание и сборка обновления…".into();
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let _ = tx.send(AppEvent::UpdateFinished(pull_build_and_restart()));
            wake_gui(&repaint);
        });
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() { return; }
        let (space, split_s, split_b, delete, ripple_delete, undo, redo, zoom_in, zoom_out, trim_in, trim_out, toggle_snap, add_marker) = ctx.input(|input| {
            let command = input.modifiers.ctrl || input.modifiers.command;
            let delete_key = input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace);
            (input.key_pressed(egui::Key::Space), input.key_pressed(egui::Key::S) && !command,
             input.key_pressed(egui::Key::B) && !command, delete_key && !input.modifiers.shift, delete_key && input.modifiers.shift,
             input.key_pressed(egui::Key::Z) && command && !input.modifiers.shift,
             input.key_pressed(egui::Key::Z) && command && input.modifiers.shift,
             input.key_pressed(egui::Key::Plus) || input.key_pressed(egui::Key::Equals), input.key_pressed(egui::Key::Minus),
             input.key_pressed(egui::Key::Q) && !command, input.key_pressed(egui::Key::W) && !command,
             input.key_pressed(egui::Key::N) && !command, input.key_pressed(egui::Key::M) && !command)
        });
        if space { self.toggle_playback(); }
        if split_s || split_b { self.split_selected(); }
        if ripple_delete { self.ripple_delete_selected(); } else if delete { self.delete_selected(); }
        if trim_in { self.ripple_trim_start(); }
        if trim_out { self.ripple_trim_end(); }
        if toggle_snap { self.snapping = !self.snapping; }
        if add_marker { self.add_marker(); }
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

    fn ripple_delete_selected(&mut self) {
        let Some(id) = self.selected_clip else { return; };
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else { return; };
        let removed = self.clips[index].clone();
        self.remember_edit();
        self.clips.remove(index);
        for clip in self.clips.iter_mut().filter(|clip| clip.start >= removed.end() - 0.001) {
            clip.start = (clip.start - removed.duration).max(0.0);
        }
        self.markers.retain(|marker| marker.at < removed.start || marker.at >= removed.end());
        for marker in self.markers.iter_mut().filter(|marker| marker.at >= removed.end()) { marker.at -= removed.duration; }
        if self.playhead >= removed.end() { self.playhead -= removed.duration; }
        else if self.playhead >= removed.start { self.playhead = removed.start; }
        self.selected_clip = None;
        self.status = "Клип удалён, дорожка схлопнута.".into();
        self.seek_timeline();
    }

    fn ripple_trim_start(&mut self) {
        let Some(id) = self.selected_clip else { return; };
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else { return; };
        let clip = self.clips[index].clone();
        let cut = self.playhead - clip.start;
        if cut < 0.05 || cut >= clip.duration - 0.05 {
            self.status = "Курсор должен находиться внутри клипа для Q.".into();
            return;
        }
        self.remember_edit();
        self.clips[index].source_in += cut;
        self.clips[index].duration -= cut;
        for later in self.clips.iter_mut().filter(|other| other.id != id && other.start >= clip.end() - 0.001) {
            later.start = (later.start - cut).max(0.0);
        }
        let trim_at = clip.start + cut;
        self.markers.retain(|marker| marker.at < clip.start || marker.at >= trim_at);
        for marker in self.markers.iter_mut().filter(|marker| marker.at >= trim_at) { marker.at -= cut; }
        self.playhead = (self.playhead - cut).max(clip.start);
        self.status = "Начало обрезано в позиции курсора с ripple-сдвигом.".into();
        self.seek_timeline();
    }

    fn ripple_trim_end(&mut self) {
        let Some(id) = self.selected_clip else { return; };
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else { return; };
        let clip = self.clips[index].clone();
        let keep = self.playhead - clip.start;
        if keep < 0.05 || keep >= clip.duration - 0.05 {
            self.status = "Курсор должен находиться внутри клипа для W.".into();
            return;
        }
        let removed_tail = clip.duration - keep;
        self.remember_edit();
        self.clips[index].duration = keep;
        for later in self.clips.iter_mut().filter(|other| other.id != id && other.start >= clip.end() - 0.001) {
            later.start = (later.start - removed_tail).max(0.0);
        }
        let trim_at = self.playhead;
        let old_end = clip.end();
        self.markers.retain(|marker| marker.at < trim_at || marker.at >= old_end);
        for marker in self.markers.iter_mut().filter(|marker| marker.at >= old_end) { marker.at -= removed_tail; }
        self.status = "Конец обрезан в позиции курсора с ripple-сдвигом.".into();
        self.seek_timeline();
    }

    fn add_marker(&mut self) {
        let colors = [[56, 189, 248], [250, 204, 21], [248, 113, 113], [192, 132, 252], [74, 222, 128]];
        let index = self.markers.len();
        self.markers.push(TimelineMarker { at: self.playhead.max(0.0), label: format!("M{}", index + 1), color: colors[index % colors.len()] });
        self.status = format!("Маркер M{} добавлен на {:.2} сек.", index + 1, self.playhead.max(0.0));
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
            let grade = ColorGrade::from_clip(&clip);
            let _ = media::start_playback_decoder(asset.path.clone(), source_at, stopped, self.frame_tx.clone(), generation, grade, self.repaint_waker());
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

fn draw_hub_module_card(ui: &mut egui::Ui, module: HubModule) -> bool {
    let accent = match module.workspace {
        Workspace::Media => Color32::from_rgb(90, 187, 214),
        Workspace::Cut | Workspace::Edit => Color32::from_rgb(119, 170, 242),
        Workspace::Color => Color32::from_rgb(193, 137, 243),
        Workspace::Audio => Color32::from_rgb(92, 210, 173),
        Workspace::Deliver => Color32::from_rgb(246, 175, 91),
    };
    let mut open = false;
    egui::Frame::new().fill(Color32::from_rgb(31, 36, 43)).stroke(Stroke::new(1.0, Color32::from_rgb(53, 61, 72)))
        .corner_radius(egui::CornerRadius::same(14)).inner_margin(16.0).show(ui, |ui| {
            ui.set_min_height(164.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(module.icon).size(28.0).color(accent));
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(module.title).strong().size(15.0));
                    ui.label(egui::RichText::new(module.subtitle).size(9.0).strong().color(accent));
                });
            });
            ui.add_space(10.0);
            ui.label(egui::RichText::new(module.description).size(12.0).color(Color32::from_gray(168)));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Встроено · версия 0.1.0").size(10.0).color(Color32::from_gray(135)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(format!("{} Открыть", icons::ARROW_RIGHT)).clicked() { open = true; }
                });
            });
        });
    open
}

fn color_wheel_widget(ui: &mut egui::Ui, label: &str, grade: &mut [f64; 3]) -> bool {
    let mut changed = false;
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(label).size(10.0).strong());
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(66.0), Sense::click_and_drag());
        let center = rect.center();
        let radius = rect.width() * 0.45;
        let painter = ui.painter();
        for segment in 0..36 {
            let start = std::f32::consts::TAU * segment as f32 / 36.0;
            let end = std::f32::consts::TAU * (segment + 1) as f32 / 36.0;
            let points = vec![center, center + Vec2::angled(start) * radius, center + Vec2::angled(end) * radius];
            painter.add(egui::Shape::convex_polygon(points, hue_color(segment as f32 / 36.0), Stroke::NONE));
        }
        painter.circle_filled(center, radius * 0.23, Color32::from_rgb(31, 35, 40));
        painter.circle_stroke(center, radius, Stroke::new(1.0, Color32::from_gray(150)));
        if response.dragged() || response.clicked() {
            if let Some(pointer) = response.interact_pointer_pos() {
                let offset = pointer - center;
                let nx = (offset.x / radius).clamp(-1.0, 1.0);
                let ny = (offset.y / radius).clamp(-1.0, 1.0);
                if nx * nx + ny * ny <= 1.0 {
                    *grade = [(0.55 * nx - 0.25 * ny) as f64, (-0.55 * nx - 0.25 * ny) as f64, (0.5 * ny) as f64];
                    changed = true;
                }
            }
        }
        let nx = ((grade[0] - grade[1]) as f32 / 1.1).clamp(-1.0, 1.0);
        let ny = (grade[2] as f32 * 2.0).clamp(-1.0, 1.0);
        let marker = center + Vec2::new(nx, ny) * radius * 0.78;
        painter.circle_filled(marker, 4.0, Color32::WHITE);
        painter.circle_stroke(marker, 5.5, Stroke::new(1.0, Color32::from_rgb(20, 24, 28)));
    });
    changed
}

fn hue_color(hue: f32) -> Color32 {
    let value = (hue.rem_euclid(1.0) * 6.0).floor() as i32;
    let fraction = hue.rem_euclid(1.0) * 6.0 - value as f32;
    let p = 0.16;
    let q = 1.0 - fraction * 0.84;
    let t = 0.16 + fraction * 0.84;
    let (r, g, b) = match value % 6 {
        0 => (1.0, t, p), 1 => (q, 1.0, p), 2 => (p, 1.0, t),
        3 => (p, q, 1.0), 4 => (t, p, 1.0), _ => (1.0, p, q),
    };
    Color32::from_rgb((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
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
    let mut viewport = options.viewport.clone().with_inner_size([1440.0, 900.0]).with_min_inner_size([960.0, 640.0]);
    if let Ok(icon_image) = image::load_from_memory(include_bytes!("../assets/icon.png")) {
        let rgba = icon_image.into_rgba8();
        viewport = viewport.with_icon(egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() });
    }
    options.viewport = viewport;
    eframe::run_native("Kadrix Hub · KadrixStudio", options, Box::new(|cc| {
        let mut fonts = egui::FontDefinitions::default();
        egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
        cc.egui_ctx.set_fonts(fonts);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(29, 32, 37);
        visuals.window_fill = Color32::from_rgb(29, 32, 37);
        visuals.extreme_bg_color = Color32::from_rgb(18, 20, 23);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(43, 47, 53);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(56, 65, 71);
        visuals.widgets.active.bg_fill = Color32::from_rgb(46, 112, 101);
        cc.egui_ctx.set_visuals(visuals);
        let mut app = KadrixApp::default();
        if let Ok(icon_image) = image::load_from_memory(include_bytes!("../assets/icon.png")) {
            let rgba = icon_image.into_rgba8();
            let color_image = egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw());
            app.brand_icon = Some(cc.egui_ctx.load_texture("kadrix-brand-icon", color_image, egui::TextureOptions::LINEAR));
        }
        Ok(Box::new(app))
    }))
}

fn remote_update_state() -> Result<(u64, String, String, bool), String> {
    let root = env!("CARGO_MANIFEST_DIR");
    let fetch = run(root, "git", &["fetch", "origin"])?;
    ensure_success("git fetch origin", &fetch)?;
    let branch = output_text(run(root, "git", &["branch", "--show-current"])?)?;
    if branch.is_empty() { return Err("не удалось определить текущую Git-ветку".into()); }
    let upstream_result = run(root, "git", &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])?;
    let has_upstream = upstream_result.status.success();
    let upstream = if has_upstream { output_text(upstream_result)? } else { format!("origin/{branch}") };
    let remote = run(root, "git", &["rev-parse", "--verify", &upstream])?;
    if !remote.status.success() { return Err(format!("удалённая ветка {upstream} не найдена")); }
    let ahead = output_text(run(root, "git", &["rev-list", "--count", &format!("HEAD..{upstream}")])?)?
        .parse::<u64>().map_err(|error| format!("не удалось сравнить коммиты: {error}"))?;
    if ahead > 0 {
        let ancestry = run(root, "git", &["merge-base", "--is-ancestor", "HEAD", &upstream])?;
        if !ancestry.status.success() { return Err("Локальная ветка разошлась с GitHub; безопасное обновление невозможно.".into()); }
    }
    Ok((ahead, upstream, branch, has_upstream))
}

fn check_for_updates() -> Result<bool, String> {
    Ok(remote_update_state()?.0 > 0)
}

fn pull_build_and_restart() -> Result<bool, String> {
    let root = env!("CARGO_MANIFEST_DIR");
    let (ahead, _upstream, branch, has_upstream) = remote_update_state()?;
    if ahead == 0 { return Ok(false); }
    let pull = if has_upstream { run(root, "git", &["pull", "--ff-only"])? }
        else { run(root, "git", &["pull", "--ff-only", "origin", &branch])? };
    ensure_success("git pull --ff-only", &pull)?;
    let build = run(root, "cargo", &["build", "--release"])?;
    ensure_success("cargo build --release", &build)?;
    let executable = std::env::current_exe().map_err(|error| format!("не удалось найти программу для перезапуска: {error}"))?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    Command::new(executable).args(args).current_dir(root).spawn()
        .map_err(|error| format!("сборка прошла, но перезапуск не удался: {error}"))?;
    Ok(true)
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
