use super::*;
use cluttr_core::watcher::{DirectoryWatcher, EventKind, WatcherConfig};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(super) struct Monitor {
    input: String,
    recursive: bool,
    session: Option<Session>,
    status: String,
    moved: usize,
    skipped: usize,
    failed: usize,
    closing: bool,
}

struct Session {
    stop: Arc<AtomicBool>,
    rx: Receiver<Update>,
}

enum Update {
    Ready,
    Sorted(sorter::SortResult),
    Finished(Result<()>),
}

fn roots(config: &AppConfig) -> impl Iterator<Item = &MonitoredDirectory> {
    config
        .monitored_directories
        .iter()
        .filter(|d| !d.manual_sort_only && d.enabled)
}

fn key(path: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(
        path.canonicalize()
            .map_err(err)?
            .to_string_lossy()
            .to_lowercase(),
    ))
}

fn check_root(path: &Path, config: &AppConfig, home: &Path) -> Result<()> {
    let p = key(path)?;
    if p.starts_with(key(home)?) {
        return Err("Choose a folder outside Cluttr’s data directory.".into());
    }
    for other in roots(config) {
        let q = key(&other.path)?;
        if p.starts_with(&q) || q.starts_with(&p) {
            return Err(
                "Choose separate folders without overlap. Use Include subfolders for a tree."
                    .into(),
            );
        }
    }
    Ok(())
}

fn watch(
    config: AppConfig,
    home: PathBuf,
    initial: bool,
    stop: &AtomicBool,
    send: impl Fn(Update),
) -> Result<()> {
    let stopped = || stop.load(Ordering::Acquire);
    let mut journal = HistoryJournal::open(&home.join("history.jsonl")).map_err(err)?;
    let mut outputs = vec![home.clone()];
    for r in config.rules.iter().filter(|r| r.enabled) {
        let dest = folder(&r.destination).map_err(|e| format!("{} • {e}", r.name))?;
        if key(&dest)?.starts_with(key(&home)?) || roots(&config).any(|d| same(&dest, &d.path)) {
            return Err(format!(
                "{} needs a destination separate from watched folders and app data.",
                r.name
            ));
        }
        outputs.push(dest);
    }
    let mut watcher = DirectoryWatcher::new(WatcherConfig {
        debounce_window: Duration::from_millis(config.monitoring.debounce_ms),
        // A second arrival with the same filename is a distinct file.
        dedup_ttl: Duration::ZERO,
        ..Default::default()
    });
    for d in roots(&config) {
        folder(&d.path.to_string_lossy())?;
        if d.recursive {
            watcher.watch_tree(d.path.clone(), outputs.clone())
        } else {
            watcher.watch(d.path.clone())
        }
        .map_err(err)?;
        if stopped() {
            return Ok(());
        }
    }
    if initial {
        watcher.include_existing();
    }
    send(Update::Ready);
    while !stopped() {
        std::thread::sleep(Duration::from_millis(500));
        if stopped() {
            break;
        }
        for event in watcher.poll().map_err(err)? {
            if stopped() {
                break;
            }
            if !matches!(event.kind, EventKind::Created | EventKind::Modified)
                || !event.path.is_file()
            {
                continue;
            }
            let root = roots(&config)
                .find(|d| event.path.starts_with(&d.path))
                .ok_or("Unknown source folder")?;
            let result =
                sorter::sort_changed_file(&config, root, &mut journal, &event.path, &stopped);
            match result {
                Ok(r) if r.moved + r.skipped > 0 || (r.failed > 0 && !stopped()) => {
                    send(Update::Sorted(r))
                }
                Err(e) if event.path.exists() => return Err(err(e)),
                _ => {}
            }
        }
    }
    Ok(())
}

impl Monitor {
    pub(super) fn active(&self) -> bool {
        self.session.is_some()
    }
    pub(super) fn start(&mut self, ctx: &Context, config: AppConfig, home: PathBuf) {
        self.start_session(ctx, config, home, false);
    }
    pub(super) fn start_session(
        &mut self,
        ctx: &Context,
        config: AppConfig,
        home: PathBuf,
        initial: bool,
    ) {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        self.session = Some(Session {
            stop: stop.clone(),
            rx,
        });
        self.moved = 0;
        self.skipped = 0;
        self.failed = 0;
        self.status = "Scanning existing files…".into();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let send = |event| {
                let _ = tx.send(event);
                ctx.request_repaint();
            };
            let result = watch(config, home, initial, &stop, send);
            send(Update::Finished(result));
        });
    }
    pub(super) fn stop(&mut self) {
        if let Some(s) = &self.session {
            s.stop.store(true, Ordering::Release);
            self.status = "Stopping monitoring…".into();
        }
    }
}

impl App {
    pub(super) fn poll_monitor(&mut self, ctx: &Context) {
        if !self.monitor.active() {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.monitor.closing = true;
            self.monitor.stop();
        }
        let mut refresh = false;
        #[cfg(windows)]
        let before = (self.monitor.moved, self.monitor.failed, self.error.clone());
        while let Some(s) = &self.monitor.session {
            match s.rx.try_recv() {
                Ok(Update::Ready) => {
                    self.monitor.status = "Watching for new and changed files".into()
                }
                Ok(Update::Sorted(r)) => {
                    self.monitor.moved += r.moved;
                    self.monitor.skipped += r.skipped;
                    self.monitor.failed += r.failed;
                    if let Some(e) = r.errors.first() {
                        self.error = e.clone()
                    }
                    refresh = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                result => {
                    match result {
                        Ok(Update::Finished(Ok(()))) => {}
                        Ok(Update::Finished(Err(e))) => self.error = e,
                        _ => self.error = "Monitoring worker closed unexpectedly.".into(),
                    }
                    self.monitor.status = "Stopped".into();
                    self.monitor.session = None;
                    refresh = true;
                    if self.monitor.closing {
                        ctx.send_viewport_cmd(ViewportCommand::Close)
                    }
                }
            }
        }
        if refresh && let Err(e) = self.refresh() {
            self.error = e;
        }
        #[cfg(windows)]
        if refresh {
            let moved = self.monitor.moved - before.0;
            let failed = self.monitor.failed > before.1
                || (!self.error.is_empty() && self.error != before.2);
            if let Some(tray) = &mut self.tray {
                if failed && self.config.general.notify_errors {
                    tray.notice(
                        true,
                        if self.monitor.active() {
                            "An automatic file operation failed. Open Cluttr to review the error."
                        } else {
                            "Monitoring stopped. Open Cluttr to check your folders and rules."
                        },
                    );
                } else if moved > 0 && self.config.general.notify_sorted {
                    tray.notice(
                        false,
                        &format!(
                            "Moved {moved} {} automatically. Open History to review or undo.",
                            if moved == 1 { "file" } else { "files" }
                        ),
                    );
                }
            }
        }
    }
    pub(super) fn monitoring(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "Folder monitoring",
            "Automatically apply active rules while Cluttr is open. Existing files stay in place until changed.",
        );
        let active = self.monitor.active();
        let count = roots(&self.config).count();
        let rules = self.config.rules.iter().filter(|r| r.enabled).count();
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if active {
                    if ui.add(action("Stop monitoring", true)).clicked() {
                        self.monitor.stop()
                    }
                } else if ui
                    .add_enabled(count > 0 && rules > 0, action("Start monitoring", true))
                    .clicked()
                {
                    self.invalidate();
                    self.monitor
                        .start(ui.ctx(), self.config.clone(), self.home.clone());
                }
                ui.colored_label(
                    if self.monitor.active() { TEAL } else { SUB },
                    if self.monitor.status.is_empty() {
                        "Stopped"
                    } else {
                        &self.monitor.status
                    },
                );
            });
            note(
                ui,
                &format!(
                    "Folders  {count}     /     Active rules  {rules}     /     Moved  {}     /     Skipped  {}     /     Failed  {}",
                    self.monitor.moved, self.monitor.skipped, self.monitor.failed
                ),
            );
            if rules == 0 && ui.button("Create a rule from a template").clicked() {
                self.page = Page::Rules;
                self.new_rule();
            }
        });
        let running = self.monitor.active();
        if !running {
            card(ui, |ui| {
                title(ui, "Add a folder");
                picker(
                    ui,
                    &mut self.monitor.input,
                    "Choose a folder or paste a full path",
                );
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.monitor.recursive, "Include subfolders");
                    if ui.button("+ Add folder").clicked() {
                        match folder(&self.monitor.input).and_then(|p| {
                            check_root(&p, &self.config, &self.home)?;
                            Ok(p)
                        }) {
                            Ok(p) => {
                                let mut next = self.config.clone();
                                let mut d = MonitoredDirectory::new(
                                    format!("watch-{:?}", std::time::SystemTime::now()),
                                    p,
                                );
                                d.recursive = self.monitor.recursive;
                                next.monitored_directories.push(d);
                                if self.save(next) {
                                    self.monitor.input.clear();
                                    self.monitor.recursive = false;
                                }
                            }
                            Err(e) => self.error = e,
                        }
                    }
                });
            });
        }
        title(ui, "Watched folders");
        note(
            ui,
            "Rule destinations inside a watched tree are excluded. Stop monitoring to edit settings, sort manually or undo.",
        );
        let mut next = self.config.clone();
        let mut changed = false;
        for (i, d) in self
            .config
            .monitored_directories
            .iter()
            .enumerate()
            .filter(|(_, d)| !d.manual_sort_only)
        {
            card(ui, |ui| {
                ui.strong(d.path.display().to_string());
                ui.add_enabled_ui(!running, |ui| {
                    ui.horizontal(|ui| {
                        changed |= ui
                            .checkbox(
                                &mut next.monitored_directories[i].recursive,
                                "Include subfolders",
                            )
                            .changed();
                        if ui.button("Remove from list").clicked() {
                            next.monitored_directories.remove(i);
                            changed = true
                        }
                    })
                });
            });
        }
        if changed {
            self.save(next);
        }
    }
}
