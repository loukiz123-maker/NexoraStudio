use std::process::{Command, Output};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui;

struct KadrixApp {
    status: String,
    updating: bool,
    result_tx: Sender<Result<String, String>>,
    result_rx: Receiver<Result<String, String>>,
}

impl Default for KadrixApp {
    fn default() -> Self {
        let (result_tx, result_rx) = mpsc::channel();
        Self {
            status: "Готово к работе".to_owned(),
            updating: false,
            result_tx,
            result_rx,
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

        let mut refresh_clicked = false;
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("KadrixStudio");
                ui.separator();
                let button = ui.add_enabled(!self.updating, egui::Button::new("🔄 Обновить"));
                refresh_clicked = button.clicked();
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Студия монтажа");
            ui.label("Основа приложения готова. Инструменты монтажа будут добавляться здесь.");
            ui.separator();
            ui.label(&self.status);
            if self.updating {
                ui.spinner();
                ui.label("Проверяем обновления и собираем приложение в фоне…");
            }
        });

        if refresh_clicked && !self.updating {
            self.start_update(ctx);
        }

        if self.updating {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
    }
}

impl KadrixApp {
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

fn check_update_and_build() -> Result<String, String> {
    let root = env!("CARGO_MANIFEST_DIR");
    let fetch = run(root, "git", &["fetch", "origin"])?;
    ensure_success("git fetch origin", &fetch)?;

    let branch = output_text(run(root, "git", &["branch", "--show-current"])?)?;
    if branch.is_empty() {
        return Err("не удалось определить текущую Git-ветку".to_owned());
    }

    let upstream_output = run(root, "git", &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])?;
    let has_configured_upstream = upstream_output.status.success();
    let upstream = if has_configured_upstream {
        output_text(upstream_output)?
    } else {
        format!("origin/{branch}")
    };

    let remote_ref = run(root, "git", &["rev-parse", "--verify", &upstream])?;
    if !remote_ref.status.success() {
        return Err(format!("ветка {upstream} не найдена; настройте upstream для текущей ветки"));
    }

    let commits = output_text(run(root, "git", &["rev-list", "--count", &format!("HEAD..{upstream}")])?)?;
    let new_commits = commits
        .parse::<u64>()
        .map_err(|_| "не удалось определить число новых коммитов".to_owned())?;

    if new_commits == 0 {
        return Ok("Обновлений нет — установлена последняя версия.".to_owned());
    }

    let can_fast_forward = run(root, "git", &["merge-base", "--is-ancestor", "HEAD", &upstream])?;
    if !can_fast_forward.status.success() {
        return Err("локальная ветка разошлась с GitHub; автоматическое обновление остановлено".to_owned());
    }

    let pull = if has_configured_upstream {
        run(root, "git", &["pull", "--ff-only"])?
    } else {
        run(root, "git", &["pull", "--ff-only", "origin", &branch])?
    };
    ensure_success("git pull", &pull)?;

    let build = run(root, "cargo", &["build", "--release"])?;
    ensure_success("cargo build --release", &build)?;

    Ok(format!(
        "Обновлено ({new_commits} новых коммитов), сборка готова. Перезапустите KadrixStudio, чтобы применить изменения."
    ))
}

fn run(directory: &str, program: &str, args: &[&str]) -> Result<Output, String> {
    Command::new(program)
        .args(args)
        .current_dir(directory)
        .output()
        .map_err(|error| format!("не удалось запустить {program}: {error}"))
}

fn ensure_success(description: &str, output: &Output) -> Result<(), String> {
    if output.status.success() {
        return Ok(());
    }

    let details = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let details = if details.is_empty() {
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    } else {
        details
    };
    Err(if details.is_empty() {
        format!("{description} завершилась с кодом {}", output.status)
    } else {
        format!("{description}: {details}")
    })
}

fn output_text(output: Output) -> Result<String, String> {
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "KadrixStudio",
        options,
        Box::new(|_creation_context| Ok(Box::<KadrixApp>::default())),
    )
}
