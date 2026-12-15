//! The application shell: screens, theme tracking, toasts, background jobs.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};

use crate::config::{Engine, Settings};
use crate::project::Store;
use crate::theme::{self, Colors, DesktopLook};
use crate::workspace::{Workspace, WsAction};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub path: Option<PathBuf>,
    pub born: Instant,
}

#[derive(Default)]
pub struct Toasts(pub Vec<Toast>);

impl Toasts {
    pub fn info(&mut self, t: impl Into<String>) {
        self.push(t, ToastKind::Info, None);
    }
    pub fn success(&mut self, t: impl Into<String>) {
        self.push(t, ToastKind::Success, None);
    }
    pub fn error(&mut self, t: impl Into<String>) {
        self.push(t, ToastKind::Error, None);
    }
    pub fn push(&mut self, t: impl Into<String>, kind: ToastKind, path: Option<PathBuf>) {
        self.0.push(Toast {
            text: t.into(),
            kind,
            path,
            born: Instant::now(),
        });
        if self.0.len() > 5 {
            self.0.remove(0);
        }
    }
}

/// GPG's secret keys and git's own `user.signingkey`.
type GpgLookup = (Result<Vec<crate::git::GpgKey>, String>, Option<String>);

/// Results of work done on background threads.
pub enum JobMsg {
    Toast(String, ToastKind, Option<PathBuf>),
    ProjectsChanged,
}

pub struct Shared<'a> {
    pub colors: &'a Colors,
    pub look: &'a DesktopLook,
    pub settings: &'a mut Settings,
    pub settings_changed: bool,
    pub store: &'a Store,
    pub toasts: &'a mut Toasts,
    pub jobs: &'a Sender<JobMsg>,
    pub show_settings: &'a mut bool,
    /// The personal reference library, and the reference manager's state.
    pub library: &'a mut crate::library::Library,
    pub refs: &'a mut crate::refs_view::RefsState,
    /// The live session, if any.
    pub live: &'a mut crate::live::Live,
}

pub struct OmatexApp {
    pub store: Store,
    pub settings: Settings,
    pub look: DesktopLook,
    pub colors: Colors,
    theme_rx: Receiver<DesktopLook>,
    pub toasts: Toasts,
    pub jobs_tx: Sender<JobMsg>,
    jobs_rx: Receiver<JobMsg>,
    pub home: crate::home::HomeState,
    pub ws: Option<Workspace>,
    pub show_settings: bool,
    pub library: crate::library::Library,
    pub refs: crate::refs_view::RefsState,
    pub live: crate::live::Live,
    /// A guest's copy of the host's project being made: the project to
    /// open, and whether the user had it already.
    live_arrival: Option<Receiver<Result<(String, bool), String>>>,
    title: String,
    pub startup_error: Option<String>,
    /// GPG secret keys for the signing setting, loaded when Settings opens.
    gpg_keys: Option<Result<Vec<crate::git::GpgKey>, String>>,
    gpg_keys_rx: Option<Receiver<GpgLookup>>,
    /// git's own `user.signingkey`.
    git_signing_key: Option<String>,
    /// The page shown in Settings.
    settings_page: crate::settings_view::SettingsPage,
    /// "How do you quit Vim?", asked before Vim key bindings go on.
    vim_quiz: Option<crate::settings_view::VimQuiz>,
}

impl OmatexApp {
    pub fn new(cc: &eframe::CreationContext<'_>, open_project: Option<String>) -> Self {
        let look = theme::read_look();
        let colors = Colors::from_palette(&look.palette);
        theme::install_fonts(&cc.egui_ctx, &look);
        cc.egui_ctx.set_theme(if colors.light {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        });
        theme::apply_style(&cc.egui_ctx, &look, &colors);
        let theme_rx = theme::watch(cc.egui_ctx.clone());
        let (jobs_tx, jobs_rx) = channel();
        let mut startup_error = None;
        let store = match Store::open(crate::config::data_dir()) {
            Ok(s) => s,
            Err(e) => {
                startup_error = Some(e.clone());
                Store::open(std::env::temp_dir().join("omatex")).expect("temporary store")
            }
        };
        if !crate::git::available() {
            startup_error =
                Some("git was not found. Version history needs it: omarchy pkg add git".into());
        }
        let settings = Settings::load();
        crate::git::set_signing(settings.signing());
        let library = crate::library::Library::load(crate::library::Library::default_path());
        if !library.load_errors.is_empty() {
            startup_error = Some(format!(
                "Part of your reference library could not be read ({}). A backup is kept when it is next saved.",
                library.load_errors[0]
            ));
        }
        let mut app = Self {
            home: crate::home::HomeState::new(&store),
            store,
            settings,
            look,
            colors,
            theme_rx,
            toasts: Toasts::default(),
            jobs_tx,
            jobs_rx,
            ws: None,
            show_settings: false,
            library,
            refs: Default::default(),
            live: Default::default(),
            live_arrival: None,
            settings_page: Default::default(),
            vim_quiz: None,
            title: String::new(),
            startup_error,
            gpg_keys: None,
            gpg_keys_rx: None,
            git_signing_key: None,
        };
        if let Some(id) = open_project {
            let found = app
                .store
                .list()
                .into_iter()
                .find(|p| p.id == id || p.meta.name.eq_ignore_ascii_case(&id));
            match found {
                Some(p) => app.open_project(&cc.egui_ctx, p.id),
                None => app.toasts.error(format!("No project called \"{id}\"")),
            }
        }
        app
    }

    /// Guest: make (or merge) the project the host sent, then open it.
    fn poll_live_arrival(&mut self, ctx: &egui::Context) {
        if let Some(project) = self.live.arrived.take() {
            // The open project is saved first (it may be the one that is
            // about to follow the session).
            if let Some(mut ws) = self.ws.take() {
                ws.close(&self.settings);
                self.home.reload(&self.store);
            }
            let root = self.store.root().to_path_buf();
            let host = self.live.host_name.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(Self::make_live_project(&root, &project, &host));
            });
            self.live_arrival = Some(rx);
        }
        let Some(rx) = &self.live_arrival else { return };
        match rx.try_recv() {
            Ok(Ok((id, existed))) => {
                self.live_arrival = None;
                // Before opening it: the window takes the session's text
                // as it opens.
                self.live.project_id = Some(id.clone());
                self.open_project(ctx, id);
                if existed {
                    self.toasts.info(format!(
                        "Your copy of \"{}\" now follows {}'s. Your earlier version is in History.",
                        self.live.project_name, self.live.host_name
                    ));
                }
            }
            Ok(Err(e)) => {
                self.live_arrival = None;
                self.toasts
                    .error(format!("Could not open the shared project: {e}"));
                if let Some(msg) = self.live.end() {
                    self.toasts.info(msg);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(_) => self.live_arrival = None,
        }
    }

    /// The project from a host, as a change file. If the user has it, their
    /// work is saved as a version (the session's text then replaces it);
    /// otherwise it becomes a new project. Returns the project and whether
    /// it existed.
    fn make_live_project(
        root: &std::path::Path,
        project: &[u8],
        host: &str,
    ) -> Result<(String, bool), String> {
        let store = Store::open(root.to_path_buf())?;
        let dir = root.join("live");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = crate::util::unique_path(&dir, "session", crate::share::EXT);
        std::fs::write(&file, project).map_err(|e| e.to_string())?;
        let r = (|| {
            let header = crate::share::read(&file, None)?;
            if let Some(p) = crate::share::find_project(&store, &header) {
                crate::git::commit_all(
                    &p.files_dir(),
                    &format!("Snapshot before joining {host}'s live session"),
                )?;
                return Ok((p.id, true));
            }
            Ok((store.import_change_file(&file)?.id, false))
        })();
        let _ = std::fs::remove_dir_all(&dir);
        r
    }

    pub fn open_project(&mut self, ctx: &egui::Context, id: String) {
        if let Some(mut ws) = self.ws.take() {
            ws.close(&self.settings);
        }
        match self.store.get(&id) {
            Some(mut p) => {
                p.touch();
                match Workspace::open(ctx, p, &self.settings, &self.colors) {
                    Ok(ws) => self.ws = Some(ws),
                    Err(e) => self.toasts.error(e),
                }
            }
            None => self.toasts.error("That project no longer exists"),
        }
        self.home.reload(&self.store);
    }

    fn poll_theme(&mut self, ctx: &egui::Context) {
        let mut latest = None;
        while let Ok(look) = self.theme_rx.try_recv() {
            latest = Some(look);
        }
        if let Some(look) = latest {
            let font_changed = look.font_file != self.look.font_file;
            let theme_changed = look.theme_name != self.look.theme_name;
            self.colors = Colors::from_palette(&look.palette);
            if font_changed {
                theme::install_fonts(ctx, &look);
            }
            ctx.set_theme(if self.colors.light {
                egui::Theme::Light
            } else {
                egui::Theme::Dark
            });
            theme::apply_style(ctx, &look, &self.colors);
            if theme_changed {
                self.toasts
                    .info(format!("Theme changed to {}", look.theme_name));
            }
            self.look = look;
            if let Some(ws) = &mut self.ws {
                ws.on_theme_changed(&self.settings, &self.colors);
            }
        }
    }

    fn poll_jobs(&mut self) {
        while let Ok(msg) = self.jobs_rx.try_recv() {
            match msg {
                JobMsg::Toast(t, k, p) => self.toasts.push(t, k, p),
                JobMsg::ProjectsChanged => self.home.reload(&self.store),
            }
        }
    }

    fn toasts_ui(&mut self, ctx: &egui::Context) {
        self.toasts.0.retain(|t| {
            t.born.elapsed() < Duration::from_secs(if t.kind == ToastKind::Error { 9 } else { 5 })
        });
        if self.toasts.0.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let c = self.colors.clone();
        let mut remove = None;
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -40.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(520.0);
                // Stack toasts flush against the right edge.
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    for (i, t) in self.toasts.0.iter().enumerate() {
                        let edge = match t.kind {
                            ToastKind::Info => c.accent,
                            ToastKind::Success => c.success,
                            ToastKind::Error => c.error,
                        };
                        egui::Frame::new()
                            .fill(c.panel)
                            .stroke(egui::Stroke::new(1.0, edge))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&t.text).color(c.fg));
                                    if let Some(p) = &t.path {
                                        if ui.small_button("Show").clicked() {
                                            let dir = if p.is_dir() {
                                                p.clone()
                                            } else {
                                                p.parent()
                                                    .map(|d| d.to_path_buf())
                                                    .unwrap_or_else(|| p.clone())
                                            };
                                            crate::util::open_external(&dir);
                                        }
                                        // A change file is sent on, not opened.
                                        if p.is_file()
                                            && !crate::share::is_change_file(p)
                                            && ui.small_button("Open").clicked()
                                        {
                                            crate::util::open_external(p);
                                        }
                                    }
                                    if ui.small_button("✖").clicked() {
                                        remove = Some(i);
                                    }
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
            });
        if let Some(i) = remove {
            self.toasts.0.remove(i);
        }
    }

    /// The GPG signing options; returns whether a setting changed.
    fn signing_ui(
        ui: &mut egui::Ui,
        s: &mut Settings,
        c: &Colors,
        keys: &Option<Result<Vec<crate::git::GpgKey>, String>>,
        git_key: &Option<String>,
        refresh: &mut bool,
    ) -> bool {
        use crate::settings_view::{divider, note, stacked_row, toggle_row};
        let mut changed = false;
        if toggle_row(
            ui,
            c,
            false,
            "Sign commits and tags with GPG",
            "Every version and tag is signed with your key. GPG asks for the key's \
             passphrase when it needs it.",
            &mut s.sign_commits,
        ) {
            changed = true;
            // Turning it on with no key chosen: take git's key, or the only one.
            if s.sign_commits
                && s.signing_key.is_empty()
                && git_key.is_none()
                && let Some(Ok(k)) = keys
                && let Some(first) = k.first()
            {
                s.signing_key = first.fingerprint.clone();
            }
        }
        divider(ui, c);
        ui.add_enabled_ui(s.sign_commits, |ui| {
            stacked_row(
                ui,
                c,
                true,
                "Signing key",
                "One of your GPG secret keys, or the key git is set up with.",
                |ui| {
                    ui.horizontal(|ui| {
                        let label_of = |key: &str| -> String {
                            if key.is_empty() {
                                return match git_key {
                                    Some(g) => format!("git's user.signingkey ({g})"),
                                    None => "git's user.signingkey (not set)".into(),
                                };
                            }
                            match keys {
                                Some(Ok(list)) => list
                                    .iter()
                                    .find(|k| k.fingerprint == key)
                                    .map(|k| k.label())
                                    .unwrap_or_else(|| format!("{key} (not found)")),
                                _ => key.to_string(),
                            }
                        };
                        let w = (ui.available_width() - 40.0).max(200.0);
                        egui::ComboBox::from_id_salt("signing-key")
                            .width(w)
                            .truncate()
                            .selected_text(label_of(&s.signing_key))
                            .show_ui(ui, |ui| {
                                changed |= ui
                                    .selectable_value(
                                        &mut s.signing_key,
                                        String::new(),
                                        label_of(""),
                                    )
                                    .changed();
                                if let Some(Ok(list)) = keys {
                                    for k in list {
                                        changed |= ui
                                            .selectable_value(
                                                &mut s.signing_key,
                                                k.fingerprint.clone(),
                                                k.label(),
                                            )
                                            .changed();
                                    }
                                }
                            });
                        if ui
                            .button("⟳")
                            .on_hover_text("Look for keys again")
                            .clicked()
                        {
                            *refresh = true;
                        }
                    });
                },
            );
            match keys {
                None => note(ui, true, "Looking for GPG keys…", c.dim),
                Some(Err(e)) => note(ui, true, &format!("Could not list GPG keys: {e}"), c.error),
                Some(Ok(list)) if list.is_empty() => note(
                    ui,
                    true,
                    "No GPG secret keys found. Make one in a terminal with: \
                     gpg --full-generate-key",
                    c.warning,
                ),
                Some(Ok(_)) => {}
            }
            if s.sign_commits && s.signing_key.is_empty() && git_key.is_none() {
                note(
                    ui,
                    true,
                    "Pick a key: git has no user.signingkey set.",
                    c.warning,
                );
            }
        });
        changed
    }

    /// Load the GPG keys for Settings in the background, once per opening
    /// (or after the refresh button).
    fn poll_gpg_keys(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.gpg_keys_rx {
            match rx.try_recv() {
                Ok((keys, git_key)) => {
                    self.gpg_keys = Some(keys);
                    self.git_signing_key = git_key;
                    self.gpg_keys_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
                Err(_) => self.gpg_keys_rx = None,
            }
        } else if self.gpg_keys.is_none() {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let _ = tx.send((
                    crate::git::secret_keys(None),
                    crate::git::configured_signing_key(),
                ));
            });
            self.gpg_keys_rx = Some(rx);
        }
    }

    fn settings_ui(&mut self, ctx: &egui::Context) {
        use crate::settings_view::SettingsPage;
        if !self.show_settings {
            // Look the keys up again next time Settings opens.
            if self.gpg_keys_rx.is_none() {
                self.gpg_keys = None;
            }
            return;
        }
        self.poll_gpg_keys(ctx);
        let mut open = true;
        let mut changed = false;
        let c = self.colors.clone();
        // Escape closes Settings (unless it is closing a drop-down or the
        // Vim question).
        if self.vim_quiz.is_none()
            && !egui::Popup::is_any_open(ctx)
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            open = false;
        }
        let page_h = 560.0;
        egui::Window::new(RichText::new("Settings").strong())
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([860.0, page_h])
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    // ---- the list of pages
                    ui.allocate_ui_with_layout(
                        egui::vec2(230.0, page_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(230.0);
                            ui.set_min_height(page_h);
                            ui.spacing_mut().item_spacing.y = 4.0;
                            for p in SettingsPage::ALL {
                                if crate::settings_view::page_button(
                                    ui,
                                    &c,
                                    p,
                                    self.settings_page == p,
                                )
                                .clicked()
                                {
                                    self.settings_page = p;
                                }
                            }
                            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(
                                    RichText::new("follows the Omarchy theme live")
                                        .small()
                                        .color(c.faint),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{} · {} {}",
                                        self.look.font_family, self.look.base_size, "pt"
                                    ))
                                    .small()
                                    .color(c.dim),
                                );
                                ui.label(
                                    RichText::new(format!("Theme: {}", self.look.theme_name))
                                        .small()
                                        .color(c.dim),
                                );
                            });
                        },
                    );
                    ui.separator();
                    // ---- the page
                    ui.vertical(|ui| {
                        let page = self.settings_page;
                        ui.label(
                            RichText::new(format!("{}  {}", page.icon(), page.label()))
                                .heading()
                                .color(c.bright),
                        );
                        ui.add_space(6.0);
                        egui::ScrollArea::vertical()
                            .id_salt(("settings-page", page as u8))
                            .auto_shrink([false, false])
                            .max_height(page_h - 40.0)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width() - 12.0);
                                changed |= self.settings_page_ui(ui, &c, page);
                            });
                    });
                });
            });
        if let Some(quiz) = &mut self.vim_quiz
            && let Some(passed) = crate::settings_view::vim_quiz(ctx, &c, quiz)
        {
            self.vim_quiz = None;
            if passed {
                self.settings.vim_mode = true;
                changed = true;
                self.toasts
                    .info("Vim key bindings are on. Esc, then :q is the way out");
            }
        }
        if changed {
            crate::git::set_signing(self.settings.signing());
            if let Err(e) = self.settings.save() {
                self.toasts.error(format!("Could not save settings: {e}"));
            }
            if let Some(ws) = &mut self.ws {
                ws.on_settings_changed(&self.settings, &self.colors);
            }
        }
        if !open {
            self.show_settings = false;
        }
    }

    /// One page of Settings; returns whether a setting changed.
    fn settings_page_ui(
        &mut self,
        ui: &mut egui::Ui,
        c: &Colors,
        page: crate::settings_view::SettingsPage,
    ) -> bool {
        use crate::settings_view::{SettingsPage, divider, note, row, row_w, section, toggle_row};
        let mut changed = false;
        let s = &mut self.settings;
        match page {
            SettingsPage::Editor => {
                section(ui, c, "Keys", |ui| {
                    let mut on = s.vim_mode;
                    if toggle_row(
                        ui,
                        c,
                        false,
                        "Vim key bindings",
                        "Vim's modes in the editor, and j, k, gg, G and friends in the \
                         project list and the PDF. Off, everything uses the usual keys: \
                         arrows, Shift to select, Ctrl+Z, Ctrl+C, Ctrl+F.",
                        &mut on,
                    ) {
                        if on {
                            // Make sure there is a way out first.
                            self.vim_quiz = Some(Default::default());
                        } else {
                            s.vim_mode = false;
                            changed = true;
                        }
                    }
                });
                section(ui, c, "Text", |ui| {
                    row(ui, c, false, "Font size", "The editor's text size.", |ui| {
                        changed |= ui
                            .add(
                                egui::Slider::new(&mut s.editor_font_size, 9.0..=32.0).step_by(0.5),
                            )
                            .changed();
                    });
                    divider(ui, c);
                    row(
                        ui,
                        c,
                        false,
                        "Indent width",
                        "Spaces per indent level, for >>, = and the formatter.",
                        |ui| {
                            let unit = if s.shiftwidth == 1 {
                                " space"
                            } else {
                                " spaces"
                            };
                            changed |= ui
                                .add(egui::Slider::new(&mut s.shiftwidth, 1..=8).suffix(unit))
                                .changed();
                        },
                    );
                    divider(ui, c);
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Wrap long lines",
                        "Long lines continue on the next screen line instead of running off \
                         to the right.",
                        &mut s.wrap,
                    );
                    divider(ui, c);
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Relative line numbers",
                        "Number lines by their distance from the cursor, handy for counts \
                         such as 5j or d3k.",
                        &mut s.relative_number,
                    );
                });
                section(ui, c, "Editing", |ui| {
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Break lines while typing",
                        "Typing past the line width starts a new line, and the word you are \
                         typing comes down with it. Comments stay comments.",
                        &mut s.hard_wrap,
                    );
                    divider(ui, c);
                    ui.add_enabled_ui(s.hard_wrap, |ui| {
                        row_w(
                            ui,
                            c,
                            true,
                            "Line width",
                            "Where lines break, in characters. A faint guide shows it in the \
                             editor. :set tw=N changes it for this session.",
                            130.0,
                            |ui| {
                                changed |= ui
                                    .add(
                                        egui::DragValue::new(&mut s.text_width)
                                            .range(20..=200)
                                            .speed(0.5)
                                            .suffix(" columns"),
                                    )
                                    .changed();
                            },
                        );
                    });
                    divider(ui, c);
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Close brackets automatically",
                        "Typing ( [ or { also adds the closing bracket.",
                        &mut s.autopairs,
                    );
                    divider(ui, c);
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Format TeX files when saving",
                        "Fixes indentation, trailing spaces, blank lines and table columns on \
                         :w or Ctrl+S. Ctrl+Shift+F or :Format formats at any time.",
                        &mut s.format_on_save,
                    );
                    divider(ui, c);
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Use the system clipboard",
                        "Yank and put go through the system clipboard (unnamedplus), so y \
                         and p work with other apps.",
                        &mut s.clipboard_unnamedplus,
                    );
                });
                section(ui, c, "Status line", |ui| {
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Show word count, headers and math",
                        "Counts the whole document, the main file and the files it includes, \
                         like Overleaf's word count.",
                        &mut s.show_word_count,
                    );
                });
            }
            SettingsPage::Writing => {
                let dicts = crate::spell::dictionaries();
                section(ui, c, "Spelling", |ui| {
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Check spelling",
                        "Misspelled words in .tex files get a red underline. Right-click one \
                         or press z= for suggestions; ]s and [s jump between them, zg adds a \
                         word to your dictionary.",
                        &mut s.spell_check,
                    );
                    divider(ui, c);
                    ui.add_enabled_ui(s.spell_check && !dicts.is_empty(), |ui| {
                        row_w(
                            ui,
                            c,
                            true,
                            "Language",
                            "The Hunspell dictionary to check with.",
                            210.0,
                            |ui| {
                                egui::ComboBox::from_id_salt("spell-dict")
                                    .width(200.0)
                                    .selected_text(crate::spell::label(&s.spell_dict))
                                    .show_ui(ui, |ui| {
                                        for (code, _) in &dicts {
                                            changed |= ui
                                                .selectable_value(
                                                    &mut s.spell_dict,
                                                    code.clone(),
                                                    crate::spell::label(code),
                                                )
                                                .changed();
                                        }
                                    });
                            },
                        );
                    });
                    if s.spell_check && !dicts.iter().any(|(c, _)| *c == s.spell_dict) {
                        note(
                            ui,
                            true,
                            if dicts.is_empty() {
                                "No English dictionary found. Install it with: omarchy pkg add \
                                 hunspell-en_us"
                            } else {
                                "That dictionary is no longer installed; pick another."
                            },
                            c.error,
                        );
                    }
                });
                section(ui, c, "Completion", |ui| {
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Tab completes",
                        "Commands, environments, labels, citations and file names. With \
                         nothing to complete, Tab indents as usual. Ctrl+N always completes.",
                        &mut s.tab_complete,
                    );
                    divider(ui, c);
                    ui.add_enabled_ui(s.tab_complete, |ui| {
                        changed |= toggle_row(
                            ui,
                            c,
                            true,
                            "Show suggestions while typing",
                            "The menu opens by itself. Tab and Shift+Tab move through it, Enter \
                             accepts; until you press Tab, Enter starts a new line as usual.",
                            &mut s.complete_while_typing,
                        );
                    });
                });
            }
            SettingsPage::Macros => {
                changed |= crate::settings_view::macros_page(ui, c, s);
            }
            SettingsPage::Compiling => {
                section(ui, c, "Compiling", |ui| {
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Recompile while typing",
                        "Compiles 1.5 seconds after you stop typing. Ctrl+Enter or Ctrl+S \
                         compile at any time.",
                        &mut s.auto_compile,
                    );
                    divider(ui, c);
                    row_w(
                        ui,
                        c,
                        false,
                        "Compiler for new projects",
                        "Each project can switch its own compiler in its toolbar.",
                        150.0,
                        |ui| {
                            egui::ComboBox::from_id_salt("default-engine")
                                .width(140.0)
                                .selected_text(s.default_engine.label())
                                .show_ui(ui, |ui| {
                                    for e in Engine::ALL {
                                        changed |= ui
                                            .selectable_value(&mut s.default_engine, e, e.label())
                                            .changed();
                                    }
                                });
                        },
                    );
                });
                section(ui, c, "PDF", |ui| {
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Show the PDF in the theme's colors",
                        "The page takes the Omarchy theme's background and the text its \
                         foreground. Downloads and exports are not changed.",
                        &mut s.pdf_theme_colors,
                    );
                });
            }
            SettingsPage::References => {
                section(ui, c, "Citing", |ui| {
                    row_w(
                        ui,
                        c,
                        false,
                        "Cite with",
                        "The command 📖 References inserts. natbib has \\citep and \\citet, biblatex \\parencite, \\textcite and \\autocite.",
                        150.0,
                        |ui| {
                            egui::ComboBox::from_id_salt("cite-command")
                                .selected_text(format!("\\{}", s.cite_command))
                                .width(140.0)
                                .show_ui(ui, |ui| {
                                    for cmd in [
                                        "cite",
                                        "citep",
                                        "citet",
                                        "parencite",
                                        "textcite",
                                        "autocite",
                                        "footcite",
                                    ] {
                                        changed |= ui
                                            .selectable_value(
                                                &mut s.cite_command,
                                                cmd.to_string(),
                                                format!("\\{cmd}"),
                                            )
                                            .changed();
                                    }
                                });
                        },
                    );
                    divider(ui, c);
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Suggest library references in \\cite{",
                        "Typing in \\cite{ also searches your library by author, title or year. \
                         The reference you pick is copied into the project's .bib file.",
                        &mut s.cite_from_library,
                    );
                });
                section(ui, c, "Library", |ui| {
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Look references up online",
                        "Pasting a DOI, an arXiv ID or an ISBN fills in the reference from \
                         doi.org, arXiv or Open Library. Only that identifier is sent.",
                        &mut s.online_lookup,
                    );
                    divider(ui, c);
                    let path = self.library.path().to_path_buf();
                    let n = self.library.entries.len();
                    row_w(
                        ui,
                        c,
                        false,
                        &format!(
                            "Library file · {n} reference{}",
                            if n == 1 { "" } else { "s" }
                        ),
                        &path.display().to_string(),
                        150.0,
                        |ui| {
                            if ui.button("🗁  Open folder").clicked()
                                && let Some(dir) = path.parent()
                            {
                                let _ = std::fs::create_dir_all(dir);
                                crate::util::open_external(dir);
                            }
                        },
                    );
                });
            }
            SettingsPage::Projects => {
                section(ui, c, "Opening a project", |ui| {
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Return to where you left off",
                        "Opens the file you had open, with the cursor where it was.",
                        &mut s.restore_position,
                    );
                    divider(ui, c);
                    ui.add_enabled_ui(s.restore_position, |ui| {
                        let desc = format!(
                            "That is {}. A project last open longer ago starts at the top of \
                             its main file.",
                            crate::util::days_in_words(s.restore_position_days)
                        );
                        row_w(ui, c, true, "Forget the spot after", &desc, 100.0, |ui| {
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut s.restore_position_days)
                                        .range(1..=3650)
                                        .speed(1.0)
                                        .suffix(" days"),
                                )
                                .changed();
                        });
                    });
                });
                section(ui, c, "Storage", |ui| {
                    let root = self.store.root().to_path_buf();
                    row_w(
                        ui,
                        c,
                        false,
                        "Projects folder",
                        &root.display().to_string(),
                        150.0,
                        |ui| {
                            if ui.button("🗁  Open folder").clicked() {
                                crate::util::open_external(&root);
                            }
                        },
                    );
                });
            }
            SettingsPage::Collab => {
                changed |= crate::settings_view::collab_page(ui, c, s);
            }
            SettingsPage::History => {
                section(ui, c, "Automatic commits", |ui| {
                    changed |= toggle_row(
                        ui,
                        c,
                        false,
                        "Commit changes to git automatically",
                        "Every project is a git repository. A commit is only made when \
                         something changed.",
                        &mut s.autocommit,
                    );
                    divider(ui, c);
                    ui.add_enabled_ui(s.autocommit, |ui| {
                        row(
                            ui,
                            c,
                            true,
                            "Commit every",
                            "While a project is open.",
                            |ui| {
                                let mut mins = s.autocommit_secs as f32 / 60.0;
                                let r = ui.add(
                                    egui::Slider::new(&mut mins, 0.25..=30.0)
                                        .logarithmic(true)
                                        .suffix(" min")
                                        .max_decimals(2),
                                );
                                if r.changed() {
                                    s.autocommit_secs =
                                        ((mins * 60.0).round() as u64).clamp(10, 1800);
                                    changed = true;
                                }
                            },
                        );
                    });
                });
                let mut refresh = false;
                section(ui, c, "Signing", |ui| {
                    changed |= Self::signing_ui(
                        ui,
                        s,
                        c,
                        &self.gpg_keys,
                        &self.git_signing_key,
                        &mut refresh,
                    );
                });
                if refresh {
                    self.gpg_keys = None;
                }
            }
        }
        changed
    }
}

impl eframe::App for OmatexApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        clipboard_keys(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_theme(&ctx);
        self.poll_jobs();
        if let Some(e) = self.startup_error.take() {
            self.toasts.error(e);
        }

        let title = match &self.ws {
            Some(ws) => format!("{} — OmaTeX", ws.project.meta.name),
            None => "OmaTeX".to_string(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        // Closing the window: save everything and record a final commit.
        if ctx.input(|i| i.viewport().close_requested())
            && let Some(ws) = &mut self.ws
        {
            ws.close(&self.settings);
        }

        let mut action = WsAction::None;
        {
            self.live.poll(&mut self.toasts);
            self.poll_live_arrival(&ctx);
            let mut shared = Shared {
                colors: &self.colors,
                look: &self.look,
                settings: &mut self.settings,
                settings_changed: false,
                store: &self.store,
                toasts: &mut self.toasts,
                jobs: &self.jobs_tx,
                show_settings: &mut self.show_settings,
                library: &mut self.library,
                refs: &mut self.refs,
                live: &mut self.live,
            };
            match &mut self.ws {
                Some(ws) => {
                    action = ws.ui(ui, &mut shared);
                    ws.live_after(&mut shared);
                }
                None => {
                    if let Some(id) = crate::home::home_ui(&mut self.home, ui, &mut shared) {
                        action = WsAction::Open(id);
                    }
                }
            }
            if shared.settings_changed {
                let _ = self.settings.save();
            }
        }
        match action {
            WsAction::None => {}
            WsAction::Home => {
                if let Some(mut ws) = self.ws.take() {
                    // A live session is about its project.
                    if self.live.is_for(&ws.project.id)
                        && let Some(msg) = self.live.end()
                    {
                        self.toasts.info(msg);
                    }
                    ws.close(&self.settings);
                }
                self.home.reload(&self.store);
            }
            WsAction::Open(id) => {
                if self.live.active()
                    && self.live.project_id.as_ref().is_some_and(|p| *p != id)
                    && let Some(msg) = self.live.end()
                {
                    self.toasts.info(msg);
                }
                // A change file imported on the home screen for a project
                // the user has: merge it there.
                let changes = self.home.take_changes(&id);
                self.open_project(&ctx, id);
                if let (Some(ws), Some(file)) = (&mut self.ws, changes) {
                    ws.pending_changes = Some(file);
                }
            }
        }
        self.settings_ui(&ctx);
        self.live
            .ui(&ctx, &self.colors, &self.settings, &mut self.toasts);
        self.toasts_ui(&ctx);
        let _ = Color32::TRANSPARENT;
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.live.end();
        let _ = std::fs::remove_dir_all(self.store.root().join("live"));
        if let Some(ws) = &mut self.ws {
            ws.close(&self.settings);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.colors.bg.to_normalized_gamma_f32()
    }
}

/// The clipboard shortcuts egui would normally handle itself (they are
/// turned off in `main`): Ctrl+C, Ctrl+X and Ctrl+V become copy, cut and
/// paste, except that the editor, when it has the keyboard, gets Ctrl+V as
/// a key (Vim's block selection; in insert mode it still pastes).
pub(crate) fn clipboard_keys(ctx: &egui::Context, raw: &mut egui::RawInput) {
    let editor = crate::editor::view::editor_had_keyboard(ctx);
    let mut out = Vec::with_capacity(raw.events.len());
    for ev in std::mem::take(&mut raw.events) {
        let egui::Event::Key {
            key,
            pressed,
            modifiers,
            ..
        } = &ev
        else {
            out.push(ev);
            continue;
        };
        use egui::Key as K;
        let ctrl = modifiers.command_only();
        let which = match key {
            K::Copy => Some(K::C),
            K::Cut => Some(K::X),
            K::Paste => Some(K::V),
            K::C | K::X | K::V if ctrl => Some(*key),
            _ => None,
        };
        let Some(which) = which else {
            out.push(ev);
            continue;
        };
        if which == K::V && editor && *key == K::V {
            out.push(ev);
            continue;
        }
        if !*pressed {
            continue;
        }
        match which {
            K::C => out.push(egui::Event::Copy),
            K::X => out.push(egui::Event::Cut),
            _ => {
                if let Some(t) = crate::editor::view::read_clipboard().filter(|t| !t.is_empty()) {
                    out.push(egui::Event::Paste(t));
                }
            }
        }
    }
    raw.events = out;
}
