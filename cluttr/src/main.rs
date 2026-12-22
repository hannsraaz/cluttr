#![windows_subsystem = "windows"]
mod monitor;
#[cfg(windows)]
mod setup;
#[cfg(windows)]
mod tray;
use cluttr_core::{
    config::{self, AppConfig, MonitoredDirectory},
    history::{HistoryJournal, OperationRecord, OperationStatus, TxState},
    rules::{Condition, ConflictPolicy, Rule},
    sorter::{self, DryRunPreview},
};
use egui::{Color32 as Color, *};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::Duration,
};

const INK: Color = Color::from_rgb(23, 38, 55);
const SUB: Color = Color::from_rgb(85, 103, 124);
const TEAL: Color = Color::from_rgb(0, 116, 101);
const LINE: Color = Color::from_rgb(217, 225, 232);
const BG: Color = Color::from_rgb(244, 247, 250);
const RED: Color = Color::from_rgb(172, 49, 53);
type Result<T> = std::result::Result<T, String>;
fn err(e: impl ToString) -> String {
    e.to_string()
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    #[cfg(windows)]
    if tray::reopen(&format!("Cluttr {}", cluttr_core::CLUTTR_APP_VERSION)) {
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([1050., 720.])
            .with_min_inner_size([830., 550.]),
        ..Default::default()
    };
    #[cfg(windows)]
    let options = eframe::NativeOptions {
        viewport: options.viewport.with_icon(tray::icon()),
        ..options
    };
    eframe::run_native(
        &format!("Cluttr {}", cluttr_core::CLUTTR_APP_VERSION),
        options,
        Box::new(|cc| {
            let ctx = &cc.egui_ctx;
            ctx.set_visuals(Visuals::light());
            ctx.style_mut(|s| {
                s.visuals.override_text_color = Some(INK);
                s.visuals.widgets.inactive.bg_fill = Color::WHITE;
                s.visuals.widgets.inactive.weak_bg_fill = BG;
                s.visuals.widgets.inactive.bg_stroke = Stroke::new(1_f32, LINE);
                s.visuals.selection.bg_fill = TEAL;
                s.spacing.item_spacing = vec2(10., 10.);
                s.spacing.button_padding = vec2(12., 8.);
                s.spacing.interact_size.y = 32.;
                for t in [TextStyle::Body, TextStyle::Button] {
                    s.text_styles.insert(t, FontId::proportional(15.));
                }
            });
            let home =
                PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing LOCALAPPDATA")?)
                    .join("Cluttr");
            match App::open(home) {
                Ok(app) => {
                    #[cfg(windows)]
                    let app = {
                        let mut app = app;
                        app.setup_tray(cc);
                        if std::env::args_os().any(|a| a == "--setup-downloads") && app.can_setup()
                        {
                            app.setup_downloads(ctx);
                        }
                        app
                    };
                    Ok(Box::new(app))
                }
                Err(e) => {
                    rfd::MessageDialog::new()
                        .set_title("Cannot open Cluttr")
                        .set_description(&e)
                        .show();
                    Err(e.into())
                }
            }
        }),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Organize,
    Monitoring,
    Rules,
    History,
    #[cfg(windows)]
    Settings,
}
struct Editor {
    index: Option<usize>,
    name: String,
    ext: String,
    dest: String,
    policy: ConflictPolicy,
    enabled: bool,
}
enum Job {
    Preview,
    Sort(DryRunPreview),
    Undo(String),
}
enum Outcome {
    Preview(DryRunPreview),
    Done(String),
}
struct App {
    #[cfg(windows)]
    tray: Option<tray::Tray>,
    monitor: monitor::Monitor,
    home: PathBuf,
    _lock: std::fs::File,
    config: AppConfig,
    source: String,
    page: Page,
    editor: Option<Editor>,
    preview: Option<DryRunPreview>,
    history: Vec<OperationRecord>,
    work: Option<Receiver<Result<Outcome>>>,
    message: String,
    error: String,
}
fn folder(path: &str) -> Result<PathBuf> {
    let p = PathBuf::from(path.trim());
    if !p.is_absolute() || !p.is_dir() || p.parent().is_none() {
        return Err("Choose an existing folder below the drive root.".into());
    }
    let check = cluttr_core::path_validation::validate_path(&p, None).map_err(err)?;
    let normal = check
        .path
        .components()
        .filter_map(|c| {
            if let std::path::Component::Normal(s) = c {
                Some(s.to_string_lossy().to_lowercase())
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    if check.contains_reparse_point
        || normal.is_empty()
        || (normal[0] == "users" && normal.len() < 3)
        || (normal[0] != "users"
            && cluttr_core::path_validation::is_protected_system_dir(&check.path))
    {
        return Err("Choose a personal folder without links or junctions.".into());
    }
    Ok(p)
}
fn same(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy()),
        _ => false,
    }
}
fn run(job: Job, config: AppConfig, home: &Path) -> Result<Outcome> {
    let journal = home.join("history.jsonl");
    if let Job::Undo(id) = job {
        HistoryJournal::open(&journal)
            .map_err(err)?
            .undo(&id)
            .map_err(err)?;
        return Ok(Outcome::Done(
            "File restored to its original folder.".into(),
        ));
    }
    let dir = config
        .monitored_directories
        .iter()
        .find(|d| d.manual_sort_only)
        .ok_or("Choose a source folder.")?;
    folder(&dir.path.to_string_lossy())?;
    if same(&dir.path, home) {
        return Err("Cluttr's data folder cannot be sorted.".into());
    }
    for rule in config.rules.iter().filter(|r| r.enabled) {
        let target = folder(&rule.destination).map_err(|e| format!("{} • {e}", rule.name))?;
        if same(&target, &dir.path) || same(&target, home) {
            return Err(format!("Choose a different destination for {}.", rule.name));
        }
    }
    if let Job::Sort(p) = job {
        let mut j = HistoryJournal::open(&journal).map_err(err)?;
        let r = sorter::sort_preview(&config, dir, &mut j, &p).map_err(err)?;
        let summary = format!(
            "{} moved    /    {} skipped    /    {} failed",
            r.moved, r.skipped, r.failed
        );
        if !r.errors.is_empty() {
            return Err(format!("{summary}\n{}", r.errors.join("\n")));
        }
        Ok(Outcome::Done(summary))
    } else {
        sorter::dry_run_preview(&config, dir)
            .map(Outcome::Preview)
            .map_err(err)
    }
}
impl App {
    fn open(home: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&home).map_err(err)?;
        let lock = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(home.join("session.lock"))
            .map_err(err)?;
        lock.try_lock()
            .map_err(|e| format!("Close the other Cluttr window and try again. {e}"))?;
        let mut config = config::load(&home.join("config.json")).map_err(err)?;
        config.rules.sort_by_key(|r| r.priority);
        let source = config
            .monitored_directories
            .iter()
            .find(|d| d.manual_sort_only)
            .map(|d| d.path.display().to_string())
            .unwrap_or_default();
        let mut app = Self {
            #[cfg(windows)]
            tray: None,
            monitor: monitor::Monitor::default(),
            home,
            _lock: lock,
            config,
            source,
            page: Page::Organize,
            editor: None,
            preview: None,
            history: vec![],
            work: None,
            message: String::new(),
            error: String::new(),
        };
        app.refresh()?;
        Ok(app)
    }
    fn refresh(&mut self) -> Result<()> {
        let j = HistoryJournal::open(&self.home.join("history.jsonl")).map_err(err)?;
        self.history = j.all().into_iter().rev().cloned().collect();
        Ok(())
    }
    fn save(&mut self, mut config: AppConfig) -> bool {
        for (i, r) in config.rules.iter_mut().enumerate() {
            r.priority = i as u32;
        }
        if let Err(e) = config::save(&config, &self.home.join("config.json")) {
            self.error = err(e);
            return false;
        }
        self.config = config;
        self.invalidate();
        true
    }
    fn invalidate(&mut self) {
        self.preview = None;
        self.error.clear();
        self.message.clear();
    }
    fn start(&mut self, ui: &Ui, job: Job) {
        self.invalidate();
        let (send, recv) = mpsc::channel();
        self.work = Some(recv);
        let config = self.config.clone();
        let home = self.home.clone();
        let ctx = ui.ctx().clone();
        self.message = match job {
            Job::Preview => "Checking files…",
            Job::Sort(_) => "Checking stability and moving files…",
            Job::Undo(_) => "Verifying and restoring file…",
        }
        .into();
        std::thread::spawn(move || {
            let _ = send.send(run(job, config, &home));
            ctx.request_repaint();
        });
    }
    fn poll(&mut self, ctx: &Context) {
        let Some(rx) = &self.work else { return };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(150));
                return;
            }
            Err(_) => Err("Worker stopped unexpectedly. Check history.".into()),
        };
        self.work = None;
        self.message.clear();
        match result {
            Ok(Outcome::Preview(p)) => self.preview = Some(p),
            Ok(Outcome::Done(s)) => {
                self.message = s;
                self.page = Page::History
            }
            Err(s) => self.error = s,
        }
        if let Err(e) = self.refresh() {
            self.error.push_str(&e)
        }
    }
    fn organize(&mut self, ui: &mut Ui) {
        #[cfg(windows)]
        if self.can_setup() {
            card(ui, |ui| {
                title(ui, "Set up Downloads");
                note(
                    ui,
                    "Sort current and future downloads into Documents, Images, Videos, Audio, Archives, Installers and Code. Subfolders and unmatched files stay in place.",
                );
                note(
                    ui,
                    "Cluttr will start at Windows sign-in and keep sorting in the tray when you close the window. Change this in Settings.",
                );
                if ui.add(action("Set up Downloads", true)).clicked() {
                    self.setup_downloads(ui.ctx());
                }
            });
            ui.add_space(8.);
        }
        heading(
            ui,
            "Organize files",
            "Review each move before applying your rules.",
        );
        card(ui, |ui| {
            title(ui, "Source folder");
            if picker(
                ui,
                &mut self.source,
                "Choose a folder or paste its full path",
            ) {
                self.invalidate();
            }
            note(
                ui,
                "Only files directly in this folder are included. Subfolders stay untouched.",
            );
        });
        let count = self.config.rules.iter().filter(|r| r.enabled).count();
        card(ui, |ui| {
            ui.horizontal(|ui| {
                title(ui, &format!("Sorting rules   ·   {count} active"));
                right(ui, |ui| {
                    if ui
                        .button(if self.config.rules.is_empty() {
                            "+ New rule"
                        } else {
                            "Manage rules"
                        })
                        .clicked()
                    {
                        self.page = Page::Rules;
                        if self.config.rules.is_empty() {
                            self.new_rule()
                        }
                    }
                });
            });
            if count == 0 {
                note(ui, "Add or enable a rule to choose which files to move.")
            } else {
                note(
                    ui,
                    &self
                        .config
                        .rules
                        .iter()
                        .filter(|r| r.enabled)
                        .map(|r| r.name.as_str())
                        .collect::<Vec<_>>()
                        .join("    /    "),
                )
            }
        });
        ui.horizontal(|ui| {
            let ready = self
                .preview
                .as_ref()
                .is_some_and(|p| p.would_move > 0 && p.errors.is_empty());
            if ui
                .add_enabled(
                    count > 0 && !self.source.trim().is_empty(),
                    action("Run preview", !ready),
                )
                .clicked()
            {
                match folder(&self.source) {
                    Ok(path) => {
                        let mut dir = MonitoredDirectory::new("manual".into(), path);
                        dir.recursive = false;
                        dir.manual_sort_only = true;
                        let mut c = self.config.clone();
                        c.monitored_directories.retain(|d| !d.manual_sort_only);
                        c.monitored_directories.push(dir);
                        if self.save(c) {
                            self.start(ui, Job::Preview)
                        }
                    }
                    Err(e) => self.error = e,
                }
            }
            let n = self.preview.as_ref().map_or(0, |p| p.would_move);
            if ui
                .add_enabled(
                    ready,
                    action(
                        &format!("Move {n} file{}", if n == 1 { "" } else { "s" }),
                        ready,
                    ),
                )
                .clicked()
                && let Some(p) = self.preview.take()
            {
                self.start(ui, Job::Sort(p));
            }
        });
        ui.add_space(4.);
        if let Some(p) = &self.preview {
            title(
                ui,
                &format!(
                    "Preview   ·   {} scanned    /    {} to move    /    {} unchanged",
                    p.total_files,
                    p.would_move,
                    p.total_files - p.would_move
                ),
            );
            for e in &p.errors {
                ui.colored_label(RED, e);
            }
            if p.operations.is_empty() {
                note(ui, "No files matched your active rules.")
            }
            for op in &p.operations {
                card(ui, |ui| {
                    let skip = op.conflict_policy == "Skip" && Path::new(&op.destination).exists();
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            if skip { SUB } else { TEAL },
                            if skip { "SKIP" } else { "MOVE" },
                        );
                        ui.strong(
                            Path::new(&op.source)
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy(),
                        );
                        note(ui, op.rule_name.as_deref().unwrap_or_default());
                    });
                    note(ui, &op.destination);
                });
            }
        } else if self.work.is_none() {
            card(ui, |ui| {
                title(ui, "Dry run");
                note(
                    ui,
                    "Run a preview to see file names and destinations. A preview never moves files.",
                );
            });
        }
    }

    fn new_rule(&mut self) {
        self.error.clear();
        self.message.clear();
        self.editor = Some(Editor {
            index: None,
            name: String::new(),
            ext: String::new(),
            dest: String::new(),
            policy: ConflictPolicy::Rename,
            enabled: true,
        });
    }
    fn rules(&mut self, ui: &mut Ui) {
        if self.editor.is_some() {
            self.edit(ui);
            return;
        }
        heading(
            ui,
            "Sorting rules",
            "Rules run from top to bottom. The first enabled match wins.",
        );
        ui.horizontal(|ui| {
            if ui.add(action("+ New rule", true)).clicked() {
                self.new_rule()
            }
            if ui.button("Back to organize").clicked() {
                self.page = Page::Organize;
            }
        });
        let mut next = self.config.clone();
        let mut changed = false;
        for (i, r) in self.config.rules.iter().enumerate() {
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(SUB, format!("{:02}", i + 1));
                    title(ui, &r.name);
                    changed |= ui.checkbox(&mut next.rules[i].enabled, "Active").changed();
                });
                note(
                    ui,
                    &format!("{}     →     {}", extensions(r), r.destination),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Edit").clicked() {
                        self.editor = Some(Editor {
                            index: Some(i),
                            name: r.name.clone(),
                            ext: extensions(r),
                            dest: r.destination.clone(),
                            policy: r.conflict_policy,
                            enabled: r.enabled,
                        });
                    }
                    if ui.add_enabled(i > 0, Button::new("Up")).clicked() {
                        next.rules.swap(i, i - 1);
                        changed = true
                    }
                    if ui
                        .add_enabled(i + 1 < self.config.rules.len(), Button::new("Down"))
                        .clicked()
                    {
                        next.rules.swap(i, i + 1);
                        changed = true
                    }
                    if ui
                        .button(RichText::new("Remove").color(RED))
                        .on_hover_text("Remove this rule only. Files will stay in place.")
                        .clicked()
                    {
                        next.rules.remove(i);
                        changed = true
                    }
                    note(ui, &format!("{:?} on conflict", r.conflict_policy));
                });
            });
        }
        if changed {
            self.save(next);
        }
        if self.config.rules.is_empty() {
            note(
                ui,
                "No rules yet. Add a rule for a file type such as PDFs or photos.",
            )
        }
    }
    fn edit(&mut self, ui: &mut Ui) {
        let e = self.editor.as_mut().unwrap();
        heading(
            ui,
            if e.index.is_some() {
                "Edit rule"
            } else {
                "New rule"
            },
            "Match file extensions and choose where those files belong.",
        );
        card(ui, |ui| {
            if e.index.is_none() {
                use cluttr_core::rules::Category::*;
                ui.horizontal_wrapped(|ui| {
                    note(ui, "Templates");
                    for (name, category) in [
                        ("Documents", Documents),
                        ("Images", Images),
                        ("Audio", Audio),
                        ("Videos", Videos),
                        ("Archives", Archives),
                        ("Code", SourceCode),
                    ] {
                        if ui
                            .button(name)
                            .on_hover_text(category.extensions().join(", "))
                            .clicked()
                        {
                            e.name = name.into();
                            e.ext = category.extensions().join(", ");
                        }
                    }
                });
            }
            ui.strong("Rule name");
            ui.add(
                TextEdit::singleline(&mut e.name)
                    .hint_text("e.g. Documents")
                    .desired_width(f32::INFINITY),
            );
            ui.strong("Extensions");
            ui.add(
                TextEdit::singleline(&mut e.ext)
                    .hint_text("pdf, txt, docx")
                    .desired_width(f32::INFINITY),
            );
            ui.strong("Destination folder");
            picker(
                ui,
                &mut e.dest,
                "Choose an existing folder or paste its path",
            );
            ui.strong("If the file already exists");
            ui.horizontal(|ui| {
                ui.radio_value(
                    &mut e.policy,
                    ConflictPolicy::Rename,
                    "Rename incoming file",
                );
                ui.radio_value(&mut e.policy, ConflictPolicy::Skip, "Skip file");
            });
            ui.checkbox(&mut e.enabled, "Enable this rule");
        });
        let mut save = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            save = ui.add(action("Save rule", true)).clicked();
            cancel = ui.button("Cancel").clicked();
        });
        if cancel {
            self.editor = None;
            self.error.clear();
            return;
        }
        if !save {
            return;
        }
        let ext: Vec<_> = e
            .ext
            .split([',', ';', ' '])
            .map(|s| s.trim().trim_start_matches('.').to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if e.name.trim().is_empty()
            || ext.is_empty()
            || ext.iter().any(|s| s.contains(['*', '?', '/', '\\', '.']))
        {
            self.error = "Enter a name and extensions such as txt, pdf.".into();
            return;
        }
        let dest = match folder(&e.dest) {
            Ok(p) => p,
            Err(s) => {
                self.error = s;
                return;
            }
        };
        if same(&dest, Path::new(&self.source)) || same(&dest, &self.home) {
            self.error =
                "Select a destination different from the source and app data folder.".into();
            return;
        }
        let mut next = self.config.clone();
        let r = Rule {
            id: e
                .index
                .map(|i| next.rules[i].id.clone())
                .unwrap_or_else(|| format!("rule-{:?}", std::time::SystemTime::now())),
            name: e.name.trim().into(),
            enabled: e.enabled,
            priority: 0,
            conditions: vec![Condition::Extensions(ext)],
            destination: dest.display().to_string(),
            conflict_policy: e.policy,
        };
        if let Some(i) = e.index {
            next.rules[i] = r
        } else {
            next.rules.push(r)
        }
        if self.save(next) {
            self.editor = None;
            self.message = "Rule saved.".into();
        }
    }
    fn history(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "History",
            "Newest first. Undo checks file contents and never replaces an existing file.",
        );
        if self.history.is_empty() {
            card(ui, |ui| {
                title(ui, "No moves yet");
                note(ui, "Completed moves, skips and failures will appear here.");
            });
        }
        let mut undo = None;
        for r in &self.history {
            card(ui, |ui| {
                let status = match (r.tx_state, r.status) {
                    (TxState::Completed, OperationStatus::Success) => "Moved",
                    (TxState::Completed, OperationStatus::Skipped) => "Skipped",
                    (TxState::Undone, _) => "Restored",
                    (TxState::Planned, _) => "Incomplete",
                    _ => "Failed",
                };
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(TEAL, status);
                    ui.strong(r.rule_name.as_deref().unwrap_or_default());
                    note(ui, &r.started_at.replace('T', " ").replace('Z', " UTC"));
                    if r.tx_state == TxState::Completed
                        && r.status == OperationStatus::Success
                        && ui.button("Undo move").clicked()
                    {
                        undo = Some(r.id.clone())
                    }
                });
                note(ui, &format!("From    {}", r.original_path.display()));
                note(ui, &format!("To         {}", r.destination_path.display()));
                if let Some(s) = &r.error {
                    ui.colored_label(RED, s);
                }
            });
        }
        if let Some(id) = undo {
            self.start(ui, Job::Undo(id))
        }
    }
}
fn extensions(r: &Rule) -> String {
    match r.conditions.first() {
        Some(Condition::Extensions(v)) => v.join(", "),
        _ => "Custom".into(),
    }
}
fn action(s: &str, primary: bool) -> Button<'static> {
    Button::new(RichText::new(s.to_owned()).strong().color(if primary {
        Color::WHITE
    } else {
        INK
    }))
    .fill(if primary { TEAL } else { Color::WHITE })
    .rounding(7.)
    .min_size(vec2(118., 39.))
}
fn picker(ui: &mut Ui, text: &mut String, hint: &str) -> bool {
    ui.horizontal(|ui| {
        let response = ui.add(
            TextEdit::singleline(text)
                .hint_text(hint)
                .desired_width(ui.available_width() - 122.),
        );
        if ui.button("Browse…").clicked()
            && let Some(p) = rfd::FileDialog::new().pick_folder()
        {
            *text = p.display().to_string();
            return true;
        }
        response.changed()
    })
    .inner
}
fn heading(ui: &mut Ui, s: &str, desc: &str) {
    ui.label(RichText::new(s).size(30.).strong());
    note(ui, desc);
    ui.add_space(8.);
}
fn title(ui: &mut Ui, s: &str) {
    ui.label(RichText::new(s).strong().size(18.));
}
fn note(ui: &mut Ui, s: &str) {
    ui.label(RichText::new(s).size(14.).color(SUB));
}
fn right(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::right_to_left(Align::Center), f);
}
fn card(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    Frame::none()
        .fill(Color::WHITE)
        .rounding(12.)
        .stroke(Stroke::new(1_f32, LINE))
        .inner_margin(18.)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            f(ui)
        });
}
impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        self.poll_monitor(ctx);
        #[cfg(windows)]
        self.update_tray(ctx);
        let busy = self.work.is_some();
        if busy && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        SidePanel::left("nav")
            .exact_width(202.)
            .resizable(false)
            .frame(Frame::none().fill(INK).inner_margin(18.))
            .show(ctx, |ui| {
                ui.add_space(10.);
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(32., 32.), Sense::hover());
                    for (i, w) in [30., 23., 16.].into_iter().enumerate() {
                        ui.painter().rect_filled(
                            Rect::from_min_size(
                                rect.min + vec2(0., i as f32 * 10. + 2.),
                                vec2(w, 7.),
                            ),
                            3.,
                            Color::from_rgb(87, 225, 193),
                        );
                    }
                    ui.label(
                        RichText::new("Cluttr")
                            .size(26.)
                            .strong()
                            .color(Color::WHITE),
                    );
                });
                ui.add_space(26.);
                ui.add_enabled_ui(!busy, |ui| {
                    for (page, label) in [
                        (Page::Organize, "Organize"),
                        (
                            Page::Monitoring,
                            if self.monitor.active() {
                                "Monitoring  •"
                            } else {
                                "Monitoring"
                            },
                        ),
                        (Page::Rules, "Rules"),
                        (Page::History, "History"),
                        #[cfg(windows)]
                        (Page::Settings, "Settings"),
                    ] {
                        let active = self.page == page;
                        let b = Button::new(RichText::new(label).size(17.).color(if active {
                            Color::WHITE
                        } else {
                            Color::from_rgb(195, 209, 222)
                        }))
                        .fill(if active { TEAL } else { INK })
                        .stroke(Stroke::NONE)
                        .rounding(8.);
                        if ui.add_sized([ui.available_width(), 44.], b).clicked()
                            && self.page != page
                        {
                            self.page = page;
                            self.error.clear();
                            self.message.clear();
                        }
                    }
                });
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.colored_label(
                        Color::LIGHT_GRAY,
                        format!("Local only   /   v{}", cluttr_core::CLUTTR_APP_VERSION),
                    );
                });
            });
        CentralPanel::default()
            .frame(Frame::none().fill(BG).inner_margin(30.))
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .id_salt(self.page as u8)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if !self.message.is_empty() {
                            ui.horizontal(|ui| {
                                if busy {
                                    ui.spinner();
                                }
                                ui.colored_label(TEAL, &self.message);
                            });
                        }
                        if !self.error.is_empty() {
                            ui.colored_label(RED, &self.error);
                        }
                        let monitoring = self.monitor.active();
                        let editable = self.page == Page::Monitoring;
                        #[cfg(windows)]
                        let editable = editable || self.page == Page::Settings;
                        if monitoring && !editable {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(TEAL, "Monitoring is on. Stop to make changes.");
                                if ui.button("View monitoring").clicked() {
                                    self.page = Page::Monitoring;
                                }
                            });
                        }
                        ui.add_enabled_ui(!busy && (!monitoring || editable), |ui| {
                            match self.page {
                                Page::Monitoring => self.monitoring(ui),
                                Page::Organize => self.organize(ui),
                                Page::Rules => self.rules(ui),
                                Page::History => self.history(ui),
                                #[cfg(windows)]
                                Page::Settings => self.settings(ui),
                            }
                        });
                    });
            });
    }
}
