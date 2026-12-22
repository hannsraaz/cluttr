use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Shell::{
            DefSubclassProc, NIF_GUID, NIF_INFO, NIIF_ERROR, NIIF_INFO, NIM_MODIFY,
            NOTIFYICONDATAW, SetWindowSubclass, Shell_NotifyIconW,
        },
        WindowsAndMessaging::*,
    },
};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE},
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const GUID: u128 = 0x9c85aa13_a8c7_45fd_89ec_6584f0fb7b07;
static CLOSE_TO_TRAY: AtomicBool = AtomicBool::new(false);
static QUITTING: AtomicBool = AtomicBool::new(false);
static HIDE: AtomicBool = AtomicBool::new(false);

fn command() -> io::Result<String> {
    let path = std::env::current_exe()?;
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("Invalid executable path"))?;
    Ok(format!("\"{path}\" --startup"))
}
fn registered() -> io::Result<bool> {
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_READ)?;
    match key.get_value::<String, _>("Cluttr") {
        Ok(value) if value == command()? => Ok(true),
        Ok(_) => Err(io::Error::other(
            "A different Cluttr installation already starts at sign-in.",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
pub(super) fn register(enable: bool) -> io::Result<()> {
    if registered()? == enable {
        return Ok(());
    }
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_SET_VALUE)?;
    if enable {
        key.set_value("Cluttr", &command()?)
    } else {
        key.delete_value("Cluttr")
    }
}

// This subclass runs on the winit thread and retains no pointers to App.
unsafe extern "system" fn minimize(
    hwnd: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _id: usize,
    _data: usize,
) -> isize {
    if msg == WM_CLOSE && CLOSE_TO_TRAY.load(Ordering::Relaxed) && !QUITTING.load(Ordering::Relaxed)
    {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
        return 0;
    }
    if msg == WM_SYSCOMMAND && (w & 0xfff0) == SC_MINIMIZE as usize && HIDE.load(Ordering::Relaxed)
    {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
        return 0;
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}
fn show(hwnd: usize) {
    // Tray callbacks run on the same message loop as the main window.
    unsafe {
        let h = hwnd as HWND;
        ShowWindow(
            h,
            if IsIconic(h) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(h);
    }
}

pub(super) fn reopen(title: &str) -> bool {
    let wide = title.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
        if hwnd.is_null() {
            return false;
        }
        ShowWindowAsync(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
    }
    true
}

pub(super) fn icon() -> IconData {
    let mut rgba = vec![0; 32 * 32 * 4];
    for y in 0..32 {
        for x in 0..32 {
            let i = (y * 32 + x) * 4;
            let bar = (6..26).contains(&x)
                && (6..26).contains(&y)
                && (y - 6) % 8 < 5
                && x < 26 - 5 * ((y - 6) / 8);
            rgba[i..i + 4].copy_from_slice(if bar {
                &[87, 225, 193, 255]
            } else {
                &[23, 38, 55, 255]
            });
        }
    }
    IconData {
        rgba,
        width: 32,
        height: 32,
    }
}

pub(super) struct Tray {
    icon: tray_icon::TrayIcon,
    hwnd: usize,
    active: bool,
    startup_hide: bool,
    menu: Menu,
    start: MenuItem,
    stop: MenuItem,
    commands: Receiver<bool>,
    last_notice: String,
}
fn wide<const N: usize>(s: &str) -> [u16; N] {
    let mut chars = [0; N];
    for (slot, ch) in chars.iter_mut().take(N - 1).zip(s.encode_utf16()) {
        *slot = ch;
    }
    chars
}
impl Tray {
    pub(super) fn notice(&mut self, error: bool, body: &str) {
        let title = if error {
            "Cluttr • Monitoring error"
        } else {
            "Cluttr • Files sorted"
        };
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.icon.window_handle(),
            guidItem: windows_sys::core::GUID::from_u128(GUID),
            uFlags: NIF_GUID | NIF_INFO,
            dwInfoFlags: if error { NIIF_ERROR } else { NIIF_INFO },
            szInfoTitle: wide(title),
            szInfo: wide(body),
            ..Default::default()
        };
        // The tray icon owns the HWND for the duration of this synchronous call.
        self.last_notice = if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) } != 0 {
            format!("Windows accepted: {body}")
        } else {
            format!(
                "Windows notification failed: {}",
                io::Error::last_os_error()
            )
        };
    }
    fn new(cc: &eframe::CreationContext<'_>) -> Result<Self> {
        let RawWindowHandle::Win32(handle) = cc.window_handle().map_err(err)?.as_raw() else {
            return Err("No Windows handle".into());
        };
        let hwnd = handle.hwnd.get() as usize;
        let open = MenuItem::with_id("open", "Open Cluttr", true, None);
        let quit = MenuItem::with_id("quit", "Quit Cluttr", true, None);
        let start = MenuItem::with_id("start", "Start monitoring", false, None);
        let stop = MenuItem::with_id("stop", "Stop monitoring", false, None);
        let menu = Menu::with_items(&[
            &open,
            &PredefinedMenuItem::separator(),
            &start,
            &stop,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .map_err(err)?;
        let image = icon();
        let icon = TrayIconBuilder::new()
            .with_guid(GUID)
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_tooltip("Cluttr • Monitoring stopped")
            .with_icon(Icon::from_rgba(image.rgba, 32, 32).map_err(err)?)
            .build()
            .map_err(err)?;
        if unsafe { SetWindowSubclass(hwnd as HWND, Some(minimize), 1, 0) } == 0 {
            return Err("Cannot attach tray controls".into());
        }
        let (tx, commands) = mpsc::channel();
        let ctx = cc.egui_ctx.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            let id = event.id.as_ref();
            if matches!(id, "start" | "stop") {
                let _ = tx.send(id == "start");
                ctx.request_repaint();
                return;
            }
            show(hwnd);
            if id == "quit" {
                QUITTING.store(true, Ordering::Relaxed);
                unsafe {
                    PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
                }
            }
        })));
        TrayIconEvent::set_event_handler(Some(move |event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                show(hwnd)
            }
        }));
        Ok(Self {
            icon,
            hwnd,
            active: false,
            startup_hide: false,
            start,
            stop,
            commands,
            menu,
            last_notice: String::new(),
        })
    }
}
pub(super) fn background_defaults() {
    CLOSE_TO_TRAY.store(true, Ordering::Relaxed);
    HIDE.store(true, Ordering::Relaxed);
}
impl App {
    pub(super) fn setup_tray(&mut self, cc: &eframe::CreationContext<'_>) {
        match registered() {
            Ok(enabled) => self.config.general.start_with_windows = enabled,
            Err(e) => self.error = err(e),
        }
        let g = &self.config.general;
        match Tray::new(cc) {
            Ok(mut tray) => {
                CLOSE_TO_TRAY.store(g.close_to_tray, Ordering::Relaxed);
                HIDE.store(g.minimize_to_tray, Ordering::Relaxed);
                tray.startup_hide =
                    g.minimize_to_tray && std::env::args_os().any(|s| s == "--startup");
                self.tray = Some(tray);
            }
            Err(e) => self.error = format!("Tray unavailable. Cluttr will stay visible. {e}"),
        }
        if g.resume_monitoring {
            self.page = Page::Monitoring;
            if self
                .config
                .monitored_directories
                .iter()
                .any(|d| !d.manual_sort_only && d.enabled)
                && self.config.rules.iter().any(|r| r.enabled)
            {
                self.monitor
                    .start(&cc.egui_ctx, self.config.clone(), self.home.clone());
            } else {
                self.error = "Add a watched folder and an active rule to resume monitoring.".into();
            }
        }
    }
    pub(super) fn update_tray(&mut self, ctx: &Context) {
        let Some(t) = &mut self.tray else { return };
        let ready = self.work.is_none()
            && self
                .config
                .monitored_directories
                .iter()
                .any(|d| d.enabled && !d.manual_sort_only)
            && self.config.rules.iter().any(|r| r.enabled);
        while let Ok(start) = t.commands.try_recv() {
            if start && ready && !self.monitor.active() {
                self.preview = None;
                self.error.clear();
                self.message.clear();
                self.monitor
                    .start(ctx, self.config.clone(), self.home.clone());
            } else if !start {
                self.monitor.stop();
            }
        }
        let can_start = ready && !self.monitor.active();
        if t.start.is_enabled() != can_start {
            t.start.set_enabled(can_start);
        }
        if t.stop.is_enabled() != self.monitor.active() {
            t.stop.set_enabled(self.monitor.active());
        }
        if t.active != self.monitor.active() {
            t.active = self.monitor.active();
            let _ = t.icon.set_tooltip(Some(if t.active {
                "Cluttr • Monitoring on"
            } else {
                "Cluttr • Monitoring stopped"
            }));
            if !t.active
                && !self.error.is_empty()
                && t.last_notice.starts_with("Windows notification failed")
            {
                show(t.hwnd);
            }
        }
        if t.startup_hide {
            if ctx.cumulative_pass_nr() < 2 {
                ctx.request_repaint();
                return;
            }
            t.startup_hide = false;
            if self.error.is_empty() {
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            }
        }
    }
    pub(super) fn settings(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "Background settings",
            "Choose how Cluttr runs on this Windows account.",
        );
        let mut next = self.config.clone();
        let g = &mut next.general;
        let mut changed = false;
        card(ui, |ui| {
            title(ui, "System tray");
            ui.add_enabled_ui(self.tray.is_some(),|ui|{
                changed|=ui.checkbox(&mut g.minimize_to_tray,"Minimize to tray").changed();
                changed|=ui.checkbox(&mut g.close_to_tray,"Close to tray").changed();
                note(ui,"Close to tray keeps monitoring active when you close the window. Use Quit Cluttr in the tray menu to exit.");
                ui.horizontal(|ui|{
                    if ui.button("Hide in tray now").clicked(){ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));}
                    if ui.button("Open tray menu").clicked() && let Some(t)=&self.tray{
                        unsafe{t.menu.show_context_menu_for_hwnd(t.icon.window_handle() as isize,None);}
                    }
                });
            });
        });
        card(ui, |ui| {
            title(ui, "Windows notifications");
            changed |= ui
                .checkbox(&mut g.notify_sorted, "Automatic file moves")
                .changed();
            changed |= ui
                .checkbox(&mut g.notify_errors, "Monitoring and sorting errors")
                .changed();
            if let Some(t) = &self.tray
                && !t.last_notice.is_empty()
            {
                note(ui, &t.last_notice);
            }
        });
        card(ui, |ui| {
            title(ui, "Startup");
            changed |= ui
                .checkbox(&mut g.start_with_windows, "Start with Windows")
                .changed();
            note(
                ui,
                "Launch at sign-in. If Minimize to tray is on, the sign-in launch stays in the tray.",
            );
            ui.separator();
            changed |= ui
                .checkbox(
                    &mut g.resume_monitoring,
                    "Automatically resume monitoring on startup",
                )
                .changed();
            note(
                ui,
                "Start watching saved folders whenever Cluttr opens. Only new or changed files are sorted. Stopping pauses this session.",
            );
        });
        if changed {
            let old = self.config.general.start_with_windows;
            let update = old != g.start_with_windows;
            if update && let Err(e) = register(g.start_with_windows) {
                self.error = err(e);
                return;
            }
            if self.save(next) {
                CLOSE_TO_TRAY.store(self.config.general.close_to_tray, Ordering::Relaxed);
                HIDE.store(self.config.general.minimize_to_tray, Ordering::Relaxed);
                self.message = "Settings saved.".into();
            } else if update && let Err(e) = register(old) {
                self.error
                    .push_str(&format!(" Startup setting could not be reverted: {e}"));
            }
        }
    }
}
