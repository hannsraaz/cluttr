use super::*;
use cluttr_core::rules::Category;

fn downloads() -> Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath},
    };
    let mut ptr = std::ptr::null_mut();
    // The shell returns a null-terminated UTF-16 string allocated with CoTaskMemAlloc.
    unsafe {
        let hr = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, std::ptr::null_mut(), &mut ptr);
        if hr < 0 || ptr.is_null() {
            CoTaskMemFree(ptr.cast());
            return Err(format!("Windows could not locate Downloads ({hr:#x})."));
        }
        let mut len = 0;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let path = std::ffi::OsString::from_wide(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(ptr.cast());
        Ok(path.into())
    }
}

fn prepare(mut config: AppConfig, root: &Path) -> Result<AppConfig> {
    if !config.rules.is_empty() || !config.monitored_directories.is_empty() {
        return Err("Your current folders and rules are already configured.".into());
    }
    folder(root.to_str().ok_or("Unsupported Downloads path")?)?;
    let mut watch = MonitoredDirectory::new("downloads".into(), root.into());
    watch.recursive = false;
    let mut manual = watch.clone();
    manual.id = "manual".into();
    manual.manual_sort_only = true;
    config.monitored_directories = vec![watch, manual];
    for (name, category, extra) in [
        ("Documents", Category::Documents, "epub"),
        ("Images", Category::Images, "avif heic heif"),
        ("Videos", Category::Videos, ""),
        ("Audio", Category::Audio, ""),
        ("Archives", Category::Archives, ""),
        (
            "Installers",
            Category::Executables,
            "apk msix appx msixbundle dmg",
        ),
        ("Code", Category::SourceCode, "ipynb winmd"),
    ] {
        let target = root.join(name);
        if !target.exists() {
            std::fs::create_dir(&target).map_err(|e| format!("Cannot create {name}: {e}"))?;
        }
        folder(target.to_str().ok_or("Unsupported category path")?)?;
        let extensions = category
            .extensions()
            .iter()
            .copied()
            .chain(extra.split_whitespace())
            .map(str::to_owned)
            .collect();
        config.rules.push(Rule {
            id: format!("downloads-{name}"),
            name: name.into(),
            enabled: true,
            priority: config.rules.len() as u32,
            conditions: vec![Condition::Extensions(extensions)],
            destination: target.display().to_string(),
            conflict_policy: ConflictPolicy::Rename,
        });
    }
    config.general.start_with_windows = true;
    config.general.resume_monitoring = true;
    config.general.close_to_tray = true;
    config.general.minimize_to_tray = true;
    Ok(config)
}

impl App {
    pub(super) fn can_setup(&self) -> bool {
        self.config.rules.is_empty()
            && self.config.monitored_directories.is_empty()
            && self.editor.is_none()
    }
    pub(super) fn setup_downloads(&mut self, ctx: &Context) {
        if self.tray.is_none() {
            self.error = "Tray unavailable. Restart Cluttr before setup.".into();
            return;
        }
        let next = match downloads().and_then(|root| prepare(self.config.clone(), &root)) {
            Ok(c) => c,
            Err(e) => {
                self.error = e;
                return;
            }
        };
        let old = self.config.general.start_with_windows;
        if let Err(e) = tray::register(true) {
            self.error = format!("Cannot enable Windows startup: {e}");
            return;
        }
        if !self.save(next) {
            if !old && let Err(e) = tray::register(false) {
                self.error.push_str(&format!(" Cannot revert startup: {e}"));
            }
            return;
        }
        tray::background_defaults();
        self.source = self.config.monitored_directories[0]
            .path
            .display()
            .to_string();
        self.page = Page::Monitoring;
        self.monitor
            .start_session(ctx, self.config.clone(), self.home.clone(), true);
        self.message =
            "Downloads setup complete. Sorting existing files and watching for new ones.".into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn first_run_sorts_then_watches_and_preserves_existing_rules() {
        let base = std::env::temp_dir().join(format!("cluttr-setup-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let root = base.join("Downloads");
        let home = base.join("settings");
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("Documents")).unwrap();
        fs::write(root.join("Documents/report.pdf"), "original").unwrap();
        fs::write(root.join("report.pdf"), "incoming").unwrap();
        fs::write(root.join("unfinished.crdownload"), "pending").unwrap();
        let config = prepare(AppConfig::default(), &root).unwrap();
        assert_eq!(config.rules.len(), 7);
        assert!(
            config.general.close_to_tray
                && config.general.start_with_windows
                && config.general.resume_monitoring
        );
        assert!(prepare(config.clone(), &root).is_err());
        config::save(&config, &home.join("config.json")).unwrap();
        let mut app = App::open(home.clone()).unwrap();
        let ctx = Context::default();
        app.monitor
            .start_session(&ctx, app.config.clone(), home, true);
        let wait = |app: &mut App, count| {
            for _ in 0..200 {
                app.poll_monitor(&ctx);
                assert!(app.error.is_empty(), "{}", app.error);
                if app.history.len() == count {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            panic!("missing move {count}")
        };
        wait(&mut app, 1);
        assert_eq!(
            fs::read(root.join("Documents/report (1).pdf")).unwrap(),
            b"incoming"
        );
        assert_eq!(
            fs::read(root.join("Documents/report.pdf")).unwrap(),
            b"original"
        );
        fs::write(root.join("new.JPG"), "photo").unwrap();
        wait(&mut app, 2);
        assert!(root.join("Images/new.JPG").exists());
        assert!(root.join("unfinished.crdownload").exists());
        app.monitor.stop();
        for _ in 0..40 {
            app.poll_monitor(&ctx);
            if !app.monitor.active() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!app.monitor.active());
        drop(app);
        fs::remove_dir_all(base).unwrap();
    }
}
