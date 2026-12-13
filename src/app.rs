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
    title: String,
    pub startup_error: Option<String>,
    /// GPG secret keys for the signing setting, loaded when Settings opens.
    gpg_keys: Option<Result<Vec<crate::git::GpgKey>, String>>,
    gpg_keys_rx: Option<Receiver<GpgLookup>>,
    /// git's own `user.signingkey`.
    git_signing_key: Option<String>,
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
                                        if p.is_file() && ui.small_button("Open").clicked() {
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
        let mut changed = false;
        let r = ui
            .checkbox(&mut s.sign_commits, "Sign commits and tags with GPG")
            .on_hover_text(
                "Every version (and tag) is signed with your GPG key. GPG asks for the key's \
                 passphrase when it needs it.",
            );
        if r.changed() {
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
        ui.add_enabled_ui(s.sign_commits, |ui| {
            ui.horizontal(|ui| {
                ui.label("Key");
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
                egui::ComboBox::from_id_salt("signing-key")
                    .width(330.0)
                    .selected_text(label_of(&s.signing_key))
                    .show_ui(ui, |ui| {
                        changed |= ui
                            .selectable_value(&mut s.signing_key, String::new(), label_of(""))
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
                    .small_button("⟳")
                    .on_hover_text("Look for keys again")
                    .clicked()
                {
                    *refresh = true;
                }
            });
            match keys {
                None => {
                    ui.label(RichText::new("Looking for GPG keys…").small().color(c.dim));
                }
                Some(Err(e)) => {
                    ui.label(
                        RichText::new(format!("Could not list GPG keys: {e}"))
                            .small()
                            .color(c.error),
                    );
                }
                Some(Ok(list)) if list.is_empty() => {
                    ui.label(
                        RichText::new(
                            "No GPG secret keys found. Make one in a terminal with: \
                             gpg --full-generate-key",
                        )
                        .small()
                        .color(c.warning),
                    );
                }
                Some(Ok(_)) => {}
            }
            if s.sign_commits && s.signing_key.is_empty() && git_key.is_none() {
                ui.label(
                    RichText::new("Pick a key: git has no user.signingkey set.")
                        .small()
                        .color(c.warning),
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
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                let s = &mut self.settings;
                ui.label(RichText::new("History").strong().color(c.accent));
                changed |= ui
                    .checkbox(&mut s.autocommit, "Commit changes to git automatically")
                    .changed();
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(s.autocommit, |ui| {
                        ui.label("Every");
                        let mut mins = s.autocommit_secs as f32 / 60.0;
                        let r = ui.add(
                            egui::Slider::new(&mut mins, 0.25..=30.0)
                                .logarithmic(true)
                                .suffix(" min")
                                .max_decimals(2),
                        );
                        if r.changed() {
                            s.autocommit_secs = ((mins * 60.0).round() as u64).clamp(10, 1800);
                            changed = true;
                        }
                    });
                });
                ui.label(
                    RichText::new("A commit is only made when something changed.")
                        .small()
                        .color(c.dim),
                );
                let mut refresh = false;
                changed |= Self::signing_ui(
                    ui,
                    s,
                    &c,
                    &self.gpg_keys,
                    &self.git_signing_key,
                    &mut refresh,
                );
                if refresh {
                    self.gpg_keys = None;
                }
                ui.add_space(8.0);
                ui.label(RichText::new("Compiling").strong().color(c.accent));
                changed |= ui
                    .checkbox(&mut s.auto_compile, "Recompile automatically while typing")
                    .changed();
                ui.horizontal(|ui| {
                    ui.label("Default compiler for new projects");
                    egui::ComboBox::from_id_salt("default-engine")
                        .selected_text(s.default_engine.label())
                        .show_ui(ui, |ui| {
                            for e in Engine::ALL {
                                changed |= ui
                                    .selectable_value(&mut s.default_engine, e, e.label())
                                    .changed();
                            }
                        });
                });
                changed |= ui
                    .checkbox(
                        &mut s.pdf_theme_colors,
                        "Show the PDF in the Omarchy theme's colors",
                    )
                    .changed();
                ui.add_space(8.0);
                ui.label(RichText::new("Editor").strong().color(c.accent));
                ui.horizontal(|ui| {
                    ui.label("Font size");
                    changed |= ui
                        .add(egui::Slider::new(&mut s.editor_font_size, 9.0..=32.0).step_by(0.5))
                        .changed();
                });
                ui.horizontal(|ui| {
                    ui.label("Indent width");
                    changed |= ui
                        .add(egui::Slider::new(&mut s.shiftwidth, 1..=8))
                        .changed();
                });
                changed |= ui
                    .checkbox(&mut s.relative_number, "Relative line numbers")
                    .changed();
                changed |= ui.checkbox(&mut s.wrap, "Wrap long lines").changed();
                changed |= ui
                    .checkbox(
                        &mut s.restore_position,
                        "Return to where you left off when opening a project",
                    )
                    .on_hover_text("Opens the file you had open, with the cursor where it was.")
                    .changed();
                ui.add_enabled_ui(s.restore_position, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        ui.label("unless it was last open");
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut s.restore_position_days)
                                    .range(1..=3650)
                                    .speed(1.0)
                                    .suffix(" days"),
                            )
                            .changed();
                        ui.label("ago or more");
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        ui.label(
                            RichText::new(format!(
                                "That is {}.",
                                crate::util::days_in_words(s.restore_position_days)
                            ))
                            .small()
                            .color(c.dim),
                        );
                    });
                });
                changed |= ui
                    .checkbox(
                        &mut s.show_word_count,
                        "Show word count, headers and math in the status line",
                    )
                    .on_hover_text(
                        "Counts the whole document (the main file and the files it \
                         includes), like Overleaf's word count.",
                    )
                    .changed();
                changed |= ui
                    .checkbox(&mut s.autopairs, "Close brackets automatically: ( [ {")
                    .changed();
                let dicts = crate::spell::dictionaries();
                ui.horizontal(|ui| {
                    changed |= ui
                        .checkbox(&mut s.spell_check, "Check spelling in")
                        .on_hover_text(
                            "Misspelled words in .tex files get a red underline. Right-click one, \
                             or press z= on it, for suggestions. ]s and [s jump between them, \
                             zg adds a word to your dictionary.",
                        )
                        .changed();
                    ui.add_enabled_ui(s.spell_check && !dicts.is_empty(), |ui| {
                        egui::ComboBox::from_id_salt("spell-dict")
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
                    });
                });
                if s.spell_check && !dicts.iter().any(|(c, _)| *c == s.spell_dict) {
                    ui.label(
                        RichText::new(if dicts.is_empty() {
                            "No English dictionary found. Install it with: omarchy pkg add hunspell-en_us"
                        } else {
                            "That dictionary is no longer installed; pick another."
                        })
                        .small()
                        .color(c.error),
                    );
                }
                changed |= ui
                    .checkbox(
                        &mut s.tab_complete,
                        "Tab completes commands, environments, labels and citations",
                    )
                    .on_hover_text(
                        "With nothing to complete, Tab indents as usual. Ctrl+N always completes.",
                    )
                    .changed();
                ui.indent("complete-while-typing", |ui| {
                    ui.add_enabled_ui(s.tab_complete, |ui| {
                        changed |= ui
                            .checkbox(
                                &mut s.complete_while_typing,
                                "Show suggestions while typing",
                            )
                            .on_hover_text(
                                "The menu opens by itself. Tab and Shift+Tab move through it, \
                                 Enter accepts. Until you press Tab, Enter starts a new line as usual.",
                            )
                            .changed();
                    });
                });
                changed |= ui
                    .checkbox(
                        &mut s.format_on_save,
                        "Format TeX files when saving (:w or Ctrl+S)",
                    )
                    .on_hover_text(
                        "Fixes indentation, trailing spaces, blank lines and table columns. \
                         Ctrl+Shift+F or :Format formats at any time.",
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut s.clipboard_unnamedplus,
                        "Yank and put use the system clipboard (unnamedplus)",
                    )
                    .changed();
                ui.add_space(8.0);
                ui.label(RichText::new("Omarchy").strong().color(c.accent));
                ui.label(format!(
                    "Theme: {}  ·  Font: {}  ·  Text size: {}",
                    self.look.theme_name, self.look.font_family, self.look.base_size
                ));
                ui.label(
                    RichText::new("OmaTeX follows the Omarchy theme, font and text size live.")
                        .small()
                        .color(c.dim),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "Projects are stored in {}",
                        self.store.root().display()
                    ))
                    .small()
                    .color(c.dim),
                );
            });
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
            let mut shared = Shared {
                colors: &self.colors,
                look: &self.look,
                settings: &mut self.settings,
                settings_changed: false,
                store: &self.store,
                toasts: &mut self.toasts,
                jobs: &self.jobs_tx,
                show_settings: &mut self.show_settings,
            };
            match &mut self.ws {
                Some(ws) => action = ws.ui(ui, &mut shared),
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
                    ws.close(&self.settings);
                }
                self.home.reload(&self.store);
            }
            WsAction::Open(id) => self.open_project(&ctx, id),
        }
        self.settings_ui(&ctx);
        self.toasts_ui(&ctx);
        let _ = Color32::TRANSPARENT;
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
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
