//! The home screen: all projects, tags, archive, trash and templates.

use eframe::egui::{self, Color32, Rect, RichText, Sense};

use crate::app::{JobMsg, Shared, ToastKind};
use crate::project::{Project, Store, Template};
use crate::theme::{Colors, mix};
use crate::util;

#[derive(Clone, PartialEq, Eq)]
pub enum Filter {
    All,
    Archived,
    Trash,
    Tag(String),
    Templates,
    /// The reference library.
    References,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Modified,
    Name,
}

enum Modal {
    NewProject {
        name: String,
        template: String,
    },
    Rename {
        id: String,
        name: String,
    },
    Tags {
        id: String,
        tags: Vec<String>,
        input: String,
    },
    Copy {
        id: String,
        name: String,
    },
    SaveTemplate {
        id: String,
        name: String,
        desc: String,
    },
    DeleteForever {
        id: String,
        name: String,
    },
    DeleteTemplate {
        id: String,
        name: String,
    },
    EmptyTrash,
}

pub struct HomeState {
    pub filter: Filter,
    search: String,
    sort: Sort,
    projects: Vec<Project>,
    templates: Vec<Template>,
    selected: usize,
    modal: Option<Modal>,
    focus_search: bool,
    /// Counts and half-typed keys (`gg`, `dd`) of the project list.
    keys: ListKeys,
    /// The list of keys is open (`?`).
    show_keys: bool,
    /// The keyboard moved the selection: scroll it into view.
    scroll_to_selected: bool,
    /// Results of a running zip import (picker + unpacking in a thread).
    import_rx: Option<std::sync::mpsc::Receiver<ImportMsg>>,
    /// Projects imported so far in the running batch.
    import_ids: Vec<String>,
    /// A change file for a project the user has: open that project and
    /// merge it (taken by the app with [`HomeState::take_changes`]).
    changes: Option<(String, std::path::PathBuf)>,
}

enum ImportMsg {
    /// The file picker closed without a choice.
    Cancelled,
    Done(Result<crate::import::Imported, String>),
    /// A change file became a new project (from whom).
    Shared(Result<(Project, String), String>),
    /// A change file for a project the user has (its id).
    Changes(String, std::path::PathBuf),
    /// All zips of this batch are done.
    Finished,
}

impl HomeState {
    pub fn new(store: &Store) -> Self {
        let mut s = Self {
            filter: Filter::All,
            search: String::new(),
            sort: Sort::Modified,
            projects: Vec::new(),
            templates: Vec::new(),
            selected: 0,
            modal: None,
            focus_search: false,
            keys: ListKeys::default(),
            show_keys: false,
            scroll_to_selected: false,
            import_rx: None,
            import_ids: Vec::new(),
            changes: None,
        };
        s.reload(store);
        s
    }

    /// The change file to merge into project `id`, if one is waiting.
    pub fn take_changes(&mut self, id: &str) -> Option<std::path::PathBuf> {
        match self.changes.take() {
            Some((pid, file)) if pid == id => Some(file),
            other => {
                self.changes = other;
                None
            }
        }
    }

    pub fn reload(&mut self, store: &Store) {
        self.projects = store.list();
        self.templates = store.templates();
    }

    fn visible(&self) -> Vec<Project> {
        let q = self.search.to_lowercase();
        let mut v: Vec<Project> = self
            .projects
            .iter()
            .filter(|p| match &self.filter {
                Filter::All => !p.meta.archived && !p.meta.trashed,
                Filter::Archived => p.meta.archived && !p.meta.trashed,
                Filter::Trash => p.meta.trashed,
                Filter::Tag(t) => !p.meta.trashed && p.meta.tags.iter().any(|x| x == t),
                Filter::Templates | Filter::References => false,
            })
            .filter(|p| {
                q.is_empty()
                    || p.meta.name.to_lowercase().contains(&q)
                    || p.meta.tags.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .cloned()
            .collect();
        match self.sort {
            Sort::Modified => v.sort_by(|a, b| b.meta.modified.cmp(&a.meta.modified)),
            Sort::Name => v.sort_by_key(|a| a.meta.name.to_lowercase()),
        }
        // Pinned projects come first, each group in the chosen order.
        v.sort_by_key(|p| !p.meta.pinned);
        v
    }
}

/// Theme colors a tag can have; they follow the Omarchy theme.
const THEME_TAG_COLORS: [(&str, &str); 8] = [
    ("accent", "Accent"),
    ("red", "Red"),
    ("orange", "Orange"),
    ("yellow", "Yellow"),
    ("green", "Green"),
    ("cyan", "Cyan"),
    ("blue", "Blue"),
    ("magenta", "Magenta"),
];

/// A theme color by name, or a `#rrggbb` color.
fn named_color(c: &Colors, name: &str) -> Option<Color32> {
    Some(match name {
        "accent" => c.accent,
        "red" => c.error,
        "orange" => c.syn_special,
        "yellow" => c.warning,
        "green" => c.success,
        "cyan" => c.syn_brace,
        "blue" => c.syn_section,
        "magenta" => c.syn_command,
        _ => return parse_hex(name),
    })
}

fn parse_hex(s: &str) -> Option<Color32> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

fn to_hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// The tag's chosen color, or an automatic one.
fn tag_color(c: &Colors, chosen: &TagColors, tag: &str) -> Color32 {
    if let Some(col) = chosen.get(tag).and_then(|n| named_color(c, n)) {
        return col;
    }
    auto_tag_color(c, tag)
}

type TagColors = std::collections::BTreeMap<String, String>;

/// A stable theme color per tag name.
fn auto_tag_color(c: &Colors, tag: &str) -> Color32 {
    let palette = [
        c.accent,
        c.syn_command,
        c.syn_env,
        c.syn_math,
        c.syn_section,
        c.syn_brace,
        c.syn_special,
    ];
    let h = tag
        .bytes()
        .fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    palette[(h as usize) % palette.len()]
}

/// A tag as a colored chip; `label` is the text shown (the tag, maybe with
/// an extra mark).
fn tag_chip(
    ui: &mut egui::Ui,
    c: &Colors,
    chosen: &TagColors,
    tag: &str,
    label: &str,
) -> egui::Response {
    let col = tag_color(c, chosen, tag);
    let b = egui::Button::new(RichText::new(label).small().color(col))
        .fill(mix(c.bg, col, 0.12))
        .stroke(egui::Stroke::new(1.0, mix(c.bg, col, 0.5)))
        .corner_radius(8.0);
    ui.add(b)
}

/// A square quick-action button showing an icon, explained on hover.
fn icon_button(
    ui: &mut egui::Ui,
    c: &Colors,
    icon: &str,
    tip: &str,
    danger: bool,
) -> egui::Response {
    let b = egui::Button::new(RichText::new(icon).size(16.0).color(if danger {
        c.error
    } else {
        c.fg
    }))
    .min_size(egui::vec2(30.0, 24.0));
    let r = ui.add(b).on_hover_text(tip);
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r
}

/// The right-click menu for a tag's color. It stays open while you pick,
/// until you click elsewhere or press Escape.
fn color_menu_popup(r: &egui::Response) -> egui::Popup<'_> {
    egui::Popup::context_menu(r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
}

/// The menu for choosing a tag's color. Returns true when it changed.
fn tag_color_menu(ui: &mut egui::Ui, c: &Colors, chosen: &mut TagColors, tag: &str) -> bool {
    let mut changed = false;
    let current = tag_color(c, chosen, tag);
    let picked = chosen.get(tag).cloned();
    ui.label(RichText::new(format!("Color of \u{201c}{tag}\u{201d}")).strong());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (key, name) in THEME_TAG_COLORS {
            let col = named_color(c, key).unwrap_or(c.accent);
            let on = picked.as_deref() == Some(key);
            let b = egui::Button::new("")
                .fill(col)
                .stroke(if on {
                    egui::Stroke::new(2.5, c.bright)
                } else {
                    egui::Stroke::new(1.0, mix(c.bg, col, 0.5))
                })
                .min_size(egui::vec2(22.0, 22.0))
                .corner_radius(11.0);
            if ui
                .add(b)
                .on_hover_text(format!("{name} (follows the theme)"))
                .clicked()
            {
                chosen.insert(tag.to_string(), key.to_string());
                changed = true;
            }
        }
    });
    ui.add_space(4.0);
    ui.label(RichText::new("Custom").small().color(c.dim));
    let mut col = current;
    if egui::color_picker::color_picker_color32(ui, &mut col, egui::color_picker::Alpha::Opaque)
        && col != current
    {
        chosen.insert(tag.to_string(), to_hex(col));
        changed = true;
    }
    ui.add_space(4.0);
    if ui
        .add_enabled(picked.is_some(), egui::Button::new("Automatic color"))
        .on_hover_text("Go back to the color picked from the tag's name")
        .clicked()
    {
        chosen.remove(tag);
        changed = true;
    }
    changed
}

/// Ask for a `.zip` or a change file.
fn pick_zip() -> Option<std::path::PathBuf> {
    util::pick_file(
        "Import a project",
        "Zip archives and OmaTeX change files",
        &["zip", "ZIP", crate::share::EXT, "OMATEX"],
    )
}

/// Import zips in the background: `pick` asks for one first, otherwise
/// `zips` are imported.
fn start_import(st: &mut HomeState, sh: &Shared, pick: bool, zips: Vec<std::path::PathBuf>) {
    if st.import_rx.is_some() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let root = sh.store.root().to_path_buf();
    let engine = sh.settings.default_engine;
    std::thread::spawn(move || {
        let zips = if pick {
            match pick_zip() {
                Some(p) => vec![p],
                None => {
                    let _ = tx.send(ImportMsg::Cancelled);
                    return;
                }
            }
        } else {
            zips
        };
        let store = match Store::open(root) {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.send(ImportMsg::Done(Err(e)));
                let _ = tx.send(ImportMsg::Finished);
                return;
            }
        };
        for z in zips {
            if crate::share::is_change_file(&z) {
                let _ = tx.send(import_change_file(&store, &z));
                continue;
            }
            let r = store.import_zip(&z, engine).map_err(|e| {
                let name = z
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                format!("Could not import {name}: {e}")
            });
            let _ = tx.send(ImportMsg::Done(r));
        }
        let _ = tx.send(ImportMsg::Finished);
    });
    st.import_rx = Some(rx);
    st.import_ids.clear();
}

/// A change file: changes for a project the user has, or a new project.
fn import_change_file(store: &Store, file: &std::path::Path) -> ImportMsg {
    let name = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let header = match crate::share::read(file, None) {
        Ok(h) => h,
        Err(e) => return ImportMsg::Shared(Err(e)),
    };
    if let Some(p) = crate::share::find_project(store, &header) {
        return ImportMsg::Changes(p.id, file.to_path_buf());
    }
    ImportMsg::Shared(
        store
            .import_change_file(file)
            .map(|p| (p, header.sender))
            .map_err(|e| format!("Could not import {name}: {e}")),
    )
}

/// Handle finished imports. Returns a project to open (when exactly one
/// zip was imported).
fn poll_import(st: &mut HomeState, ui: &egui::Ui, sh: &mut Shared) -> Option<String> {
    let rx = st.import_rx.as_ref()?;
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(100));
    let mut reload = false;
    let mut finished = false;
    while let Ok(m) = rx.try_recv() {
        match m {
            ImportMsg::Cancelled => finished = true,
            ImportMsg::Finished => finished = true,
            ImportMsg::Done(Ok(r)) => {
                let mut text = format!(
                    "Imported \"{}\" ({} file{})",
                    r.project.meta.name,
                    r.files,
                    if r.files == 1 { "" } else { "s" }
                );
                if r.skipped > 0 {
                    text.push_str(&format!(
                        "; left out {} unsafe or unneeded entr{}",
                        r.skipped,
                        if r.skipped == 1 { "y" } else { "ies" }
                    ));
                }
                sh.toasts.success(text);
                st.import_ids.push(r.project.id);
                reload = true;
            }
            ImportMsg::Done(Err(e)) => sh.toasts.error(e),
            ImportMsg::Shared(Ok((p, sender))) => {
                sh.toasts.success(format!(
                    "Made \"{}\" from {sender}'s change file. Use Share to send your changes back.",
                    p.meta.name
                ));
                st.import_ids.push(p.id);
                reload = true;
            }
            ImportMsg::Shared(Err(e)) => sh.toasts.error(e),
            ImportMsg::Changes(id, file) => {
                st.changes = Some((id.clone(), file));
                st.import_ids.push(id);
            }
        }
    }
    if reload {
        st.reload(sh.store);
    }
    if !finished {
        return None;
    }
    st.import_rx = None;
    // Open a single import straight away; several stay on the home screen.
    let ids = std::mem::take(&mut st.import_ids);
    if ids.len() == 1 {
        ids.into_iter().next()
    } else {
        None
    }
}

/// Pin or unpin a project, keeping the list selection on it.
fn toggle_pin(st: &mut HomeState, sh: &mut Shared, p: &Project) {
    let v = !p.meta.pinned;
    if let Err(e) = mutate(sh.store, &p.id, |p| p.meta.pinned = v) {
        sh.toasts
            .error(format!("Could not pin \"{}\": {e}", p.meta.name));
        return;
    }
    st.reload(sh.store);
    if let Some(i) = st.visible().iter().position(|q| q.id == p.id) {
        st.selected = i;
    }
}

fn mutate(store: &Store, id: &str, f: impl FnOnce(&mut Project)) -> Result<(), String> {
    let mut p = store.get(id).ok_or("Project not found")?;
    f(&mut p);
    p.save_meta()
}

fn export_zip(p: &Project, sh: &Shared) {
    let p = p.clone();
    let tx = sh.jobs.clone();
    std::thread::spawn(move || {
        let dir = crate::config::downloads_dir();
        let _ = std::fs::create_dir_all(&dir);
        let out = util::unique_path(&dir, &p.meta.name, "zip");
        let msg = match crate::project::zip_project(&p, &out) {
            Ok(()) => JobMsg::Toast(
                format!(
                    "Saved {}",
                    out.file_name().unwrap_or_default().to_string_lossy()
                ),
                ToastKind::Success,
                Some(out),
            ),
            Err(e) => JobMsg::Toast(format!("Download failed: {e}"), ToastKind::Error, None),
        };
        let _ = tx.send(msg);
    });
}

/// Compile (latexmk skips the work when nothing changed) and copy the PDF.
fn export_pdf(p: &Project, sh: &mut Shared) {
    let p = p.clone();
    let tx = sh.jobs.clone();
    sh.toasts
        .info(format!("Preparing the PDF of \"{}\"…", p.meta.name));
    std::thread::spawn(move || {
        let r = crate::compile::run_blocking(
            &p.files_dir(),
            &p.build_dir(),
            &p.meta.main_file,
            p.meta.engine,
            None,
        );
        let msg = match r.pdf {
            Some(pdf) => {
                let dir = crate::config::downloads_dir();
                let _ = std::fs::create_dir_all(&dir);
                let out = util::unique_path(&dir, &p.meta.name, "pdf");
                match std::fs::copy(&pdf, &out) {
                    Ok(_) => JobMsg::Toast(
                        format!(
                            "Saved {}",
                            out.file_name().unwrap_or_default().to_string_lossy()
                        ),
                        ToastKind::Success,
                        Some(out),
                    ),
                    Err(e) => {
                        JobMsg::Toast(format!("Download failed: {e}"), ToastKind::Error, None)
                    }
                }
            }
            None => JobMsg::Toast(
                format!(
                    "\"{}\" did not compile to a PDF. Open it to see the log.",
                    p.meta.name
                ),
                ToastKind::Error,
                None,
            ),
        };
        let _ = tx.send(msg);
    });
}

/// Returns the id of a project to open.
pub fn home_ui(st: &mut HomeState, ui: &mut egui::Ui, sh: &mut Shared) -> Option<String> {
    let c = sh.colors.clone();
    let mut open: Option<String> = None;
    let mut changed = false;
    // A project to pin or unpin, from the row icon, its menu or `p`.
    let mut pin_req: Option<Project> = None;

    // Zip files dropped onto the home screen are imported as projects.
    let dropped: Vec<std::path::PathBuf> = ui.input(|i| {
        i.raw
            .dropped_files
            .iter()
            .map(|f| f.path().to_path_buf())
            .filter(|p| {
                p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip"))
                    || crate::share::is_change_file(p)
            })
            .collect()
    });
    let others = ui.input(|i| i.raw.dropped_files.len()) - dropped.len();
    if others > 0 {
        sh.toasts
            .info("Only .zip files and change files can be imported here. Open a project to add other files to it");
    }
    if !dropped.is_empty() {
        if st.import_rx.is_some() {
            sh.toasts
                .info("Wait for the current import to finish, then drop again");
        } else {
            sh.toasts.info(format!(
                "Importing {} file{}…",
                dropped.len(),
                if dropped.len() == 1 { "" } else { "s" }
            ));
            start_import(st, sh, false, dropped);
        }
    }
    if let Some(id) = poll_import(st, ui, sh) {
        open = Some(id);
    }

    // ------------------------------------------------------------------ sidebar
    egui::Panel::left("home-side")
        .exact_size(230.0)
        .frame(
            egui::Frame::new()
                .fill(c.panel)
                .inner_margin(egui::Margin::symmetric(14, 16)),
        )
        .show(ui, |ui| {
            ui.label(RichText::new("OmaTeX").heading().strong().color(c.accent));
            ui.label(RichText::new("LaTeX, offline").small().color(c.dim));
            ui.add_space(14.0);
            let new_btn =
                egui::Button::new(RichText::new("+  New Project").strong().color(c.on_accent))
                    .fill(c.accent)
                    .min_size(egui::vec2(ui.available_width(), 34.0));
            if ui.add(new_btn).on_hover_text("n").clicked() {
                st.modal = Some(Modal::NewProject {
                    name: String::new(),
                    template: "builtin-blank".into(),
                });
            }
            ui.add_space(6.0);
            let busy = st.import_rx.is_some();
            let import_btn = egui::Button::new(
                RichText::new(if busy { "Importing…" } else { "⬇  Import" }).color(c.fg),
            )
            .min_size(egui::vec2(ui.available_width(), 30.0));
            if ui
                .add_enabled(!busy, import_btn)
                .on_hover_text(format!(
                    "Make a project from a .zip, e.g. one downloaded from Overleaf, or from a change file someone sent you ({})\nYou can also drop files onto this window",
                    if sh.settings.vim_mode { "i" } else { "Ctrl+O" }
                ))
                .clicked()
            {
                start_import(st, sh, true, Vec::new());
            }
            ui.add_space(6.0);
            if sh.live.active() {
                let btn = egui::Button::new(RichText::new("●  Live session").color(c.success))
                    .min_size(egui::vec2(ui.available_width(), 30.0));
                if ui.add(btn).clicked() {
                    sh.live.window = true;
                }
            } else {
                let btn = egui::Button::new(RichText::new("⇅  Join live session").color(c.fg))
                    .min_size(egui::vec2(ui.available_width(), 30.0));
                if ui
                    .add(btn)
                    .on_hover_text("Join someone's project with the invite code they sent you")
                    .clicked()
                {
                    sh.live.join = Some(Default::default());
                }
            }
            ui.add_space(14.0);
            let count = |f: &Filter| -> usize {
                st.projects
                    .iter()
                    .filter(|p| match f {
                        Filter::All => !p.meta.archived && !p.meta.trashed,
                        Filter::Archived => p.meta.archived && !p.meta.trashed,
                        Filter::Trash => p.meta.trashed,
                        _ => false,
                    })
                    .count()
            };
            let nav = |ui: &mut egui::Ui,
                       st: &mut HomeState,
                       f: Filter,
                       label: &str,
                       n: Option<usize>| {
                let sel = st.filter == f;
                let text = match n {
                    Some(n) => format!("{label}  ·  {n}"),
                    None => label.to_string(),
                };
                let b = egui::Button::new(RichText::new(text).color(if sel {
                    c.on_accent
                } else {
                    c.fg
                }))
                .fill(if sel { c.accent } else { Color32::TRANSPARENT })
                .stroke(egui::Stroke::NONE)
                .min_size(egui::vec2(ui.available_width(), 26.0));
                if ui.add(b).clicked() {
                    st.filter = f;
                    st.selected = 0;
                }
            };
            let (na, nr, nt) = (
                count(&Filter::All),
                count(&Filter::Archived),
                count(&Filter::Trash),
            );
            nav(ui, st, Filter::All, "All Projects", Some(na));
            nav(ui, st, Filter::Archived, "Archived", Some(nr));
            nav(ui, st, Filter::Trash, "Trash", Some(nt));
            ui.add_space(10.0);
            nav(
                ui,
                st,
                Filter::Templates,
                "Templates",
                Some(st.templates.len()),
            );
            let was = st.filter == Filter::References;
            nav(
                ui,
                st,
                Filter::References,
                "References",
                Some(sh.library.entries.len()),
            );
            if !was && st.filter == Filter::References {
                sh.refs.opened(false);
            }
            ui.add_space(14.0);
            ui.label(RichText::new("TAGS").small().strong().color(c.dim));
            let tags = sh.store.all_tags(&st.projects);
            if tags.is_empty() {
                ui.label(
                    RichText::new("Right-click a project to tag it")
                        .small()
                        .color(c.faint),
                );
            }
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height(ui.available_height() - 60.0)
                .show(ui, |ui| {
                    for (t, n) in tags {
                        let sel = st.filter == Filter::Tag(t.clone());
                        let col = tag_color(&c, &sh.settings.tag_colors, &t);
                        let b = egui::Button::new(
                            RichText::new(format!("●  {t}  ·  {n}")).color(if sel {
                                c.on_accent
                            } else {
                                col
                            }),
                        )
                        .fill(if sel { col } else { Color32::TRANSPARENT })
                        .stroke(egui::Stroke::NONE)
                        .min_size(egui::vec2(ui.available_width(), 24.0));
                        let r = ui
                            .add(b)
                            .on_hover_text("Show projects with this tag. Right-click to change its color.");
                        if r.clicked() {
                            st.filter = Filter::Tag(t.clone());
                            st.selected = 0;
                        }
                        color_menu_popup(&r).show(|ui| {
                            if tag_color_menu(ui, &c, &mut sh.settings.tag_colors, &t) {
                                sh.settings_changed = true;
                            }
                        });
                    }
                });
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                if ui.button("⚙  Settings").clicked() {
                    *sh.show_settings = !*sh.show_settings;
                }
                ui.label(
                    RichText::new(format!("Theme: {}", sh.look.theme_name))
                        .small()
                        .color(c.faint),
                );
            });
        });

    // The key that opens the list of keys must not close it again.
    let help_was_open = st.show_keys;
    // ------------------------------------------------------------------ main
    egui::CentralPanel::default_margins()
        .frame(
            egui::Frame::new()
                .fill(c.bg)
                .inner_margin(egui::Margin::symmetric(28, 20)),
        )
        .show(ui, |ui| {
            // Keys, unless a text field, a dialog or Settings has them.
            let typing = ui.ctx().memory(|m| m.focused().is_some());
            let mut list_keys = Vec::new();
            st.scroll_to_selected = false;
            if !typing
                && st.modal.is_none()
                && !*sh.show_settings
                && !st.show_keys
                && sh.live.join.is_none()
            {
                let events = ui.input(|i| i.events.clone());
                for k in st.keys.parse(&events, sh.settings.vim_mode) {
                    match k {
                        ListKey::NextFilter | ListKey::PrevFilter => {
                            let at = FILTER_CYCLE
                                .iter()
                                .position(|f| *f == st.filter)
                                .unwrap_or(0);
                            let n = FILTER_CYCLE.len();
                            let to = if k == ListKey::NextFilter { at + 1 } else { at + n - 1 };
                            st.filter = FILTER_CYCLE[to % n].clone();
                            st.selected = 0;
                        }
                        ListKey::Help => st.show_keys = true,
                        other => list_keys.push(other),
                    }
                }
            }
            if st.filter == Filter::Templates {
                templates_ui(st, ui, sh, &c);
                return;
            }
            if st.filter == Filter::References {
                ui.label(RichText::new("References").heading().strong());
                ui.label(
                    RichText::new(
                        "Your reference library, shared by all your projects. In a project, 📖 References (Ctrl+Shift+R) cites from it.",
                    )
                    .color(c.dim),
                );
                ui.add_space(12.0);
                let _ = crate::refs_view::show(ui, &c, sh.settings, sh.library, sh.refs, None);
                return;
            }
            let title = match &st.filter {
                Filter::All => "All Projects".to_string(),
                Filter::Archived => "Archived Projects".to_string(),
                Filter::Trash => "Trash".to_string(),
                Filter::Tag(t) => format!("Tag: {t}"),
                Filter::Templates | Filter::References => unreachable!(),
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).heading().strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("sort")
                        .selected_text(if st.sort == Sort::Modified {
                            "Last modified"
                        } else {
                            "Name"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut st.sort, Sort::Modified, "Last modified");
                            ui.selectable_value(&mut st.sort, Sort::Name, "Name");
                        });
                    if st.filter == Filter::Trash
                        && st.projects.iter().any(|p| p.meta.trashed)
                        && ui.button("Empty trash…").clicked()
                    {
                        st.modal = Some(Modal::EmptyTrash);
                    }
                });
            });
            ui.add_space(8.0);
            let search = ui.add(
                egui::TextEdit::singleline(&mut st.search)
                    .hint_text(if sh.settings.vim_mode {
                        "🔍  Search projects and tags   ( / )"
                    } else {
                        "🔍  Search projects and tags   ( Ctrl+F )"
                    })
                    .desired_width(f32::INFINITY),
            );
            if st.focus_search {
                search.request_focus();
                st.focus_search = false;
            }
            if search.changed() {
                st.selected = 0;
            }
            if search.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                st.search.clear();
                search.surrender_focus();
            }
            ui.add_space(10.0);

            let list = st.visible();
            if st.selected >= list.len() {
                st.selected = list.len().saturating_sub(1);
            }

            // Keyboard navigation (only when no text field has focus).
            let last = list.len().saturating_sub(1);
            for k in list_keys {
                let cur = list.get(st.selected);
                let live = cur.filter(|p| !p.meta.trashed);
                let before = st.selected;
                match k {
                    ListKey::Down(n) => st.selected = st.selected.saturating_add(n).min(last),
                    ListKey::Up(n) => st.selected = st.selected.saturating_sub(n),
                    ListKey::Top => st.selected = 0,
                    ListKey::Bottom => st.selected = last,
                    ListKey::Go(n) => st.selected = n.saturating_sub(1).min(last),
                    ListKey::Open => {
                        if let Some(p) = live {
                            open = Some(p.id.clone());
                        }
                    }
                    ListKey::Search => st.focus_search = true,
                    ListKey::Escape => {
                        // Esc clears a search left in the box.
                        if !st.search.is_empty() {
                            st.search.clear();
                            st.selected = 0;
                        }
                    }
                    ListKey::New => {
                        st.modal = Some(Modal::NewProject {
                            name: String::new(),
                            template: "builtin-blank".into(),
                        });
                    }
                    ListKey::Import => start_import(st, sh, true, Vec::new()),
                    ListKey::Pin => {
                        if let Some(p) = live {
                            pin_req = Some(p.clone());
                        }
                    }
                    ListKey::Rename => {
                        if let Some(p) = live {
                            st.modal = Some(Modal::Rename {
                                id: p.id.clone(),
                                name: p.meta.name.clone(),
                            });
                        }
                    }
                    ListKey::Tags => {
                        if let Some(p) = live {
                            st.modal = Some(Modal::Tags {
                                id: p.id.clone(),
                                tags: p.meta.tags.clone(),
                                input: String::new(),
                            });
                        }
                    }
                    ListKey::Copy => {
                        if let Some(p) = live {
                            st.modal = Some(Modal::Copy {
                                id: p.id.clone(),
                                name: format!("Copy of {}", p.meta.name),
                            });
                        }
                    }
                    ListKey::Archive => {
                        if let Some(p) = live {
                            let v = !p.meta.archived;
                            let _ = mutate(sh.store, &p.id, |p| p.meta.archived = v);
                            sh.toasts.info(if v {
                                format!("Archived \"{}\"", p.meta.name)
                            } else {
                                format!("Moved \"{}\" back to your projects", p.meta.name)
                            });
                            changed = true;
                        }
                    }
                    ListKey::Trash => match cur {
                        // In the trash, Delete deletes for good (after asking).
                        Some(p) if p.meta.trashed => {
                            st.modal = Some(Modal::DeleteForever {
                                id: p.id.clone(),
                                name: p.meta.name.clone(),
                            });
                        }
                        Some(p) => {
                            let _ = mutate(sh.store, &p.id, |p| p.meta.trashed = true);
                            sh.toasts.info(format!(
                                "Moved \"{}\" to the trash ({} restores it there)",
                                p.meta.name,
                                if sh.settings.vim_mode { "u" } else { "the ↺ button" }
                            ));
                            changed = true;
                        }
                        None => {}
                    },
                    ListKey::Restore => {
                        if let Some(p) = cur.filter(|p| p.meta.trashed) {
                            let _ = mutate(sh.store, &p.id, |p| p.meta.trashed = false);
                            sh.toasts.info(format!("Restored \"{}\"", p.meta.name));
                            changed = true;
                        }
                    }
                    ListKey::DeleteForever => {
                        if let Some(p) = cur.filter(|p| p.meta.trashed) {
                            st.modal = Some(Modal::DeleteForever {
                                id: p.id.clone(),
                                name: p.meta.name.clone(),
                            });
                        }
                    }
                    ListKey::NextFilter | ListKey::PrevFilter | ListKey::Help => {}
                }
                if st.selected != before {
                    st.scroll_to_selected = true;
                }
                // A modal takes the rest of the keys.
                if st.modal.is_some() {
                    break;
                }
            }

            if list.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    let msg = match st.filter {
                        Filter::All
                            if st
                                .projects
                                .iter()
                                .all(|p| p.meta.trashed || p.meta.archived)
                                && st.search.is_empty() =>
                        {
                            "No projects yet. Create your first one!"
                        }
                        Filter::Trash => "The trash is empty",
                        Filter::Archived => "No archived projects",
                        _ => "No matching projects",
                    };
                    ui.label(RichText::new(msg).color(c.dim));
                });
                return;
            }

            // Header and rows share the same column geometry.
            let cols = |left: f32, width: f32| -> [Rect; 4] {
                let (actions, date) = (215.0_f32, 140.0_f32);
                let rest = (width - actions - date).max(220.0);
                let (name, tags) = (rest * 0.55, rest * 0.45);
                let xs = [
                    left,
                    left + name,
                    left + name + tags,
                    left + name + tags + date,
                ];
                let ws = [name, tags, date, actions];
                std::array::from_fn(|i| {
                    Rect::from_min_size(egui::pos2(xs[i], 0.0), egui::vec2(ws[i], 0.0))
                })
            };
            let cell = |ui: &mut egui::Ui,
                        row: Rect,
                        col: Rect,
                        pad: f32,
                        add: &mut dyn FnMut(&mut egui::Ui)| {
                let r = Rect::from_min_max(
                    egui::pos2(col.left() + pad, row.top()),
                    egui::pos2(col.right() - pad, row.bottom()),
                );
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(r)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        ui.set_clip_rect(r.intersect(ui.clip_rect()));
                        add(ui)
                    },
                );
            };
            {
                let (hr, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 20.0), Sense::hover());
                let cs = cols(hr.left(), hr.width());
                for (i, label) in ["Title", "Tags", "Last modified", "Actions"]
                    .iter()
                    .enumerate()
                {
                    ui.painter().text(
                        egui::pos2(cs[i].left() + 10.0, hr.center().y),
                        egui::Align2::LEFT_CENTER,
                        *label,
                        egui::TextStyle::Small.resolve(ui.style()),
                        c.dim,
                    );
                }
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (i, p) in list.iter().enumerate() {
                        let selected = i == st.selected;
                        let (rr, row) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 40.0),
                            Sense::click(),
                        );
                        if selected {
                            ui.painter().rect(
                                rr.shrink(1.0),
                                0.0,
                                c.raised,
                                egui::Stroke::new(1.0, c.accent),
                                egui::StrokeKind::Inside,
                            );
                        } else if row.hovered() {
                            ui.painter()
                                .rect_filled(rr, 0.0, c.raised.gamma_multiply(0.6));
                        }
                        let cs = cols(rr.left(), rr.width());
                        // A line under the last pinned project.
                        if p.meta.pinned && list.get(i + 1).is_some_and(|q| !q.meta.pinned) {
                            ui.painter().hline(
                                rr.x_range(),
                                rr.bottom(),
                                egui::Stroke::new(1.0, c.border),
                            );
                        }
                        let pointer_in_row =
                            ui.ctx().pointer_hover_pos().is_some_and(|q| rr.contains(q));
                        cell(ui, rr, cs[0], 10.0, &mut |ui| {
                            // The pin: always shown on pinned projects, and on
                            // the others when the pointer is on the row.
                            let pin_w = 22.0;
                            if p.meta.pinned || (!p.meta.trashed && (pointer_in_row || selected)) {
                                let color = if p.meta.pinned { c.accent } else { c.faint };
                                let key = if sh.settings.vim_mode { " (p)" } else { "" };
                                let tip = if p.meta.pinned {
                                    format!("Pinned to the top. Click to unpin{key}")
                                } else {
                                    format!("Pin to the top{key}")
                                };
                                let (r, pin) =
                                    ui.allocate_exact_size(egui::vec2(pin_w, 20.0), Sense::click());
                                let color = if pin.hovered() && !p.meta.trashed {
                                    c.bright
                                } else {
                                    color
                                };
                                ui.painter().text(
                                    r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "📌",
                                    egui::FontId::proportional(14.0),
                                    color,
                                );
                                if !p.meta.trashed {
                                    let pin = pin.on_hover_text(tip);
                                    if pin.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if pin.clicked() {
                                        pin_req = Some(p.clone());
                                    }
                                }
                            } else {
                                ui.add_space(pin_w + ui.spacing().item_spacing.x);
                            }
                            let name = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(&p.meta.name)
                                            .strong()
                                            .color(if p.meta.trashed { c.dim } else { c.bright }),
                                    )
                                    .truncate()
                                    .sense(Sense::click()),
                                )
                                .on_hover_text(if p.meta.trashed {
                                    "In the trash"
                                } else {
                                    "Open"
                                });
                            if name.hovered() && !p.meta.trashed {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if name.clicked() && !p.meta.trashed {
                                open = Some(p.id.clone());
                            }
                        });
                        // A right-click on a tag opens its color menu, not the row's.
                        let mut chip_menu = false;
                        cell(ui, rr, cs[1], 10.0, &mut |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for t in &p.meta.tags {
                                let chip = tag_chip(ui, &c, &sh.settings.tag_colors, t, t)
                                    .on_hover_text(
                                        "Show projects with this tag. Right-click to change its color.",
                                    );
                                if chip.clicked() {
                                    st.filter = Filter::Tag(t.clone());
                                }
                                chip_menu |= chip.secondary_clicked();
                                color_menu_popup(&chip).show(|ui| {
                                    if tag_color_menu(ui, &c, &mut sh.settings.tag_colors, t) {
                                        sh.settings_changed = true;
                                    }
                                });
                            }
                            if !p.meta.trashed
                                && ui
                                    .small_button(if p.meta.tags.is_empty() {
                                        "+ tag"
                                    } else {
                                        "+"
                                    })
                                    .on_hover_text("Edit tags")
                                    .clicked()
                            {
                                st.modal = Some(Modal::Tags {
                                    id: p.id.clone(),
                                    tags: p.meta.tags.clone(),
                                    input: String::new(),
                                });
                            }
                        });
                        cell(ui, rr, cs[2], 10.0, &mut |ui| {
                            ui.label(RichText::new(util::ago(p.meta.modified)).color(c.dim))
                                .on_hover_text(util::local_datetime(p.meta.modified));
                        });
                        cell(ui, rr, cs[3], 6.0, &mut |ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            if p.meta.trashed {
                                if icon_button(ui, &c, "↺", "Restore from the trash", false).clicked() {
                                    let _ = mutate(sh.store, &p.id, |p| p.meta.trashed = false);
                                    changed = true;
                                }
                                if icon_button(ui, &c, "✖", "Delete forever…", true).clicked() {
                                    st.modal = Some(Modal::DeleteForever {
                                        id: p.id.clone(),
                                        name: p.meta.name.clone(),
                                    });
                                }
                            } else {
                                if icon_button(ui, &c, "🗐", "Make a copy…", false).clicked() {
                                    st.modal = Some(Modal::Copy {
                                        id: p.id.clone(),
                                        name: format!("Copy of {}", p.meta.name),
                                    });
                                }
                                if icon_button(ui, &c, "📦", "Download the source as a .zip (to ~/Downloads)", false)
                                    .clicked()
                                {
                                    export_zip(p, sh);
                                }
                                if icon_button(ui, &c, "📄", "Download the PDF (to ~/Downloads)", false).clicked() {
                                    export_pdf(p, sh);
                                }
                                let (icon, tip) = if p.meta.archived {
                                    ("📤", "Unarchive: move back to All Projects")
                                } else {
                                    ("📥", "Archive: hide from All Projects")
                                };
                                if icon_button(ui, &c, icon, tip, false).clicked() {
                                    let v = !p.meta.archived;
                                    let _ = mutate(sh.store, &p.id, |p| p.meta.archived = v);
                                    sh.toasts.info(if v {
                                        format!("Archived \"{}\"", p.meta.name)
                                    } else {
                                        format!("Moved \"{}\" back to your projects", p.meta.name)
                                    });
                                    changed = true;
                                }
                                if icon_button(ui, &c, "🗑", "Move to the trash", false).clicked() {
                                    let _ = mutate(sh.store, &p.id, |p| p.meta.trashed = true);
                                    sh.toasts
                                        .info(format!("Moved \"{}\" to the trash", p.meta.name));
                                    changed = true;
                                }
                            }
                        });
                        if row.clicked() {
                            st.selected = i;
                        }
                        if row.double_clicked() && !p.meta.trashed {
                            open = Some(p.id.clone());
                        }
                        if !chip_menu {
                            row.container_context_menu(|ui| {
                                if !p.meta.trashed {
                                    if ui.button("Open").clicked() {
                                        open = Some(p.id.clone());
                                        ui.close();
                                    }
                                    let pin_label = if p.meta.pinned { "Unpin" } else { "Pin to top" };
                                    if ui.button(pin_label).clicked() {
                                        pin_req = Some(p.clone());
                                        ui.close();
                                    }
                                    if ui.button("Rename…").clicked() {
                                        st.modal = Some(Modal::Rename {
                                            id: p.id.clone(),
                                            name: p.meta.name.clone(),
                                        });
                                        ui.close();
                                    }
                                    if ui.button("Tags…").clicked() {
                                        st.modal = Some(Modal::Tags {
                                            id: p.id.clone(),
                                            tags: p.meta.tags.clone(),
                                            input: String::new(),
                                        });
                                        ui.close();
                                    }
                                    if ui.button("Make a copy…").clicked() {
                                        st.modal = Some(Modal::Copy {
                                            id: p.id.clone(),
                                            name: format!("Copy of {}", p.meta.name),
                                        });
                                        ui.close();
                                    }
                                    if ui.button("Save as template…").clicked() {
                                        st.modal = Some(Modal::SaveTemplate {
                                            id: p.id.clone(),
                                            name: p.meta.name.clone(),
                                            desc: String::new(),
                                        });
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button("Download source (.zip)").clicked() {
                                        export_zip(p, sh);
                                        ui.close();
                                    }
                                    if ui.button("Download PDF").clicked() {
                                        export_pdf(p, sh);
                                        ui.close();
                                    }
                                    if ui.button("Open folder").clicked() {
                                        util::open_external(&p.files_dir());
                                        ui.close();
                                    }
                                    ui.separator();
                                    let arch = if p.meta.archived {
                                        "Unarchive"
                                    } else {
                                        "Archive"
                                    };
                                    if ui.button(arch).clicked() {
                                        let v = !p.meta.archived;
                                        let _ = mutate(sh.store, &p.id, |p| p.meta.archived = v);
                                        changed = true;
                                        ui.close();
                                    }
                                    if ui.button("Move to trash").clicked() {
                                        let _ = mutate(sh.store, &p.id, |p| p.meta.trashed = true);
                                        changed = true;
                                        ui.close();
                                    }
                                } else {
                                    if ui.button("Restore").clicked() {
                                        let _ = mutate(sh.store, &p.id, |p| p.meta.trashed = false);
                                        changed = true;
                                        ui.close();
                                    }
                                    if ui.button("Delete forever…").clicked() {
                                        st.modal = Some(Modal::DeleteForever {
                                            id: p.id.clone(),
                                            name: p.meta.name.clone(),
                                        });
                                        ui.close();
                                    }
                                }
                            });
                        }
                        if selected && !row.rect.is_negative() {
                            // Keep the keyboard selection visible.
                            if st.scroll_to_selected {
                                row.scroll_to_me(None);
                            }
                        }
                    }
                });
        });

    if let Some(id) = modals(st, ui.ctx(), sh, &c) {
        open = Some(id);
    }
    if st.show_keys {
        keys_help(
            ui.ctx(),
            &c,
            sh.settings.vim_mode,
            help_was_open,
            &mut st.show_keys,
        );
    }
    if changed {
        st.reload(sh.store);
    }
    if let Some(p) = pin_req {
        toggle_pin(st, sh, &p);
        ui.ctx().request_repaint();
    }
    // While files are dragged over the window, say what dropping does.
    if ui.input(|i| !i.raw.hovered_files.is_empty()) {
        let r = ui.ctx().content_rect();
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("home-drop"),
        ));
        painter.rect_filled(r, 0.0, c.bg.gamma_multiply(0.85));
        painter.rect_stroke(
            r.shrink(6.0),
            8.0,
            egui::Stroke::new(2.0, c.accent),
            egui::StrokeKind::Inside,
        );
        painter.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            "Drop .zip or change files to import them",
            egui::FontId::proportional(22.0),
            c.fg,
        );
    }
    open
}

fn templates_ui(st: &mut HomeState, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors) {
    let ids: Vec<String> = st.templates.iter().map(|t| t.id.clone()).collect();
    let custom_order = !sh.store.template_order().is_empty();
    // A new order for the templates (from a drop or the menu).
    let mut reorder: Option<Vec<String>> = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Templates").heading().strong());
        if custom_order {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button("Reset order")
                    .on_hover_text("Put the templates back in the usual order")
                    .clicked()
                {
                    reorder = Some(Vec::new());
                }
            });
        }
    });
    ui.label(RichText::new("Start a project from a template. Make your own with “Save as template” on any project. Drag a card to change the order.").color(c.dim));
    ui.add_space(14.0);
    let mut delete = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // A grid of equal cards: as many columns as fit, at least 260px wide.
            let gap = 12.0;
            let avail = ui.available_width();
            let per_row = ((avail + gap) / (260.0 + gap)).floor().max(1.0) as usize;
            let card_w = (avail - gap * (per_row as f32 - 1.0)) / per_row as f32;
            let card_h = 148.0;
            let templates = st.templates.clone();
            for chunk in templates.chunks(per_row) {
                let (row, _) = ui.allocate_exact_size(egui::vec2(avail, card_h), Sense::hover());
                for (i, t) in chunk.iter().enumerate() {
                    let r = Rect::from_min_size(
                        egui::pos2(row.left() + i as f32 * (card_w + gap), row.top()),
                        egui::vec2(card_w, card_h),
                    );
                    // The whole card can be dragged (its buttons still
                    // click), and right-clicked for the order menu.
                    let card = ui.interact(
                        r,
                        egui::Id::unique(("template-card", &t.id)),
                        Sense::click_and_drag(),
                    );
                    if card.drag_started() {
                        egui::DragAndDrop::set_payload(ui.ctx(), t.id.clone());
                    }
                    let dragging = card.dragged();
                    ui.painter().rect(
                        r,
                        0.0,
                        if dragging { c.raised } else { c.panel },
                        egui::Stroke::new(1.0, if dragging { c.accent } else { c.border }),
                        egui::StrokeKind::Inside,
                    );
                    if dragging {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        // The card's name follows the pointer.
                        if let Some(at) = ui.ctx().pointer_interact_pos() {
                            let painter = ui.ctx().layer_painter(egui::LayerId::new(
                                egui::Order::Tooltip,
                                egui::Id::unique("template-drag-ghost"),
                            ));
                            let g = painter.layout_no_wrap(
                                t.meta.name.clone(),
                                egui::TextStyle::Button.resolve(ui.style()),
                                c.bright,
                            );
                            let gr = Rect::from_min_size(
                                at + egui::vec2(12.0, 8.0),
                                g.size() + egui::vec2(16.0, 10.0),
                            );
                            painter.rect(
                                gr,
                                3.0,
                                c.raised,
                                egui::Stroke::new(1.0, c.accent),
                                egui::StrokeKind::Inside,
                            );
                            painter.galley(gr.min + egui::vec2(8.0, 5.0), g, c.bright);
                        }
                    } else if card.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                    }
                    // Where a dragged card would go: a line before or after this one.
                    let dragged = card.dnd_hover_payload::<String>().filter(|p| **p != t.id);
                    if let Some(at) = ui.ctx().pointer_hover_pos().filter(|_| dragged.is_some()) {
                        let after = at.x > r.center().x;
                        let x = if after {
                            r.right() + gap / 2.0
                        } else {
                            r.left() - gap / 2.0
                        };
                        ui.painter().line_segment(
                            [egui::pos2(x, r.top()), egui::pos2(x, r.bottom())],
                            egui::Stroke::new(3.0, c.accent),
                        );
                    }
                    if let Some(what) = card.dnd_release_payload::<String>()
                        && *what != t.id
                    {
                        let after = ui
                            .ctx()
                            .pointer_interact_pos()
                            .is_some_and(|at| at.x > r.center().x);
                        reorder = Some(moved(&ids, &what, &t.id, after));
                    }
                    card.context_menu(|ui| {
                        let at = ids.iter().position(|id| *id == t.id).unwrap_or(0);
                        let last = ids.len().saturating_sub(1);
                        if ui
                            .add_enabled(at > 0, egui::Button::new("Move earlier"))
                            .clicked()
                        {
                            reorder = Some(moved(&ids, &t.id, &ids[at - 1], false));
                            ui.close();
                        }
                        if ui
                            .add_enabled(at < last, egui::Button::new("Move later"))
                            .clicked()
                        {
                            reorder = Some(moved(&ids, &t.id, &ids[at + 1], true));
                            ui.close();
                        }
                        if ui
                            .add_enabled(at > 0, egui::Button::new("Move to the start"))
                            .clicked()
                        {
                            reorder = Some(moved(&ids, &t.id, &ids[0], false));
                            ui.close();
                        }
                        if ui
                            .add_enabled(at < last, egui::Button::new("Move to the end"))
                            .clicked()
                        {
                            reorder = Some(moved(&ids, &t.id, &ids[last], true));
                            ui.close();
                        }
                        if custom_order {
                            ui.separator();
                            if ui.button("Reset order").clicked() {
                                reorder = Some(Vec::new());
                                ui.close();
                            }
                        }
                    });
                    let inner = r.shrink(14.0);
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(inner)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            ui.set_clip_rect(inner.expand(2.0).intersect(ui.clip_rect()));
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&t.meta.name).strong().color(c.bright),
                                    )
                                    .truncate(),
                                );
                                if !t.is_builtin() {
                                    ui.label(RichText::new("yours").small().color(c.accent));
                                }
                            });
                            ui.add_space(2.0);
                            let desc = if t.meta.description.is_empty() {
                                "No description"
                            } else {
                                &t.meta.description
                            };
                            ui.add(
                                egui::Label::new(RichText::new(desc).small().color(c.dim)).wrap(),
                            );
                        },
                    );
                    // Buttons pinned to the bottom of the card.
                    let br = Rect::from_min_max(
                        egui::pos2(inner.left(), inner.bottom() - 26.0),
                        inner.max,
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(br)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Use template").color(c.on_accent),
                                    )
                                    .fill(c.accent),
                                )
                                .clicked()
                            {
                                st.modal = Some(Modal::NewProject {
                                    name: String::new(),
                                    template: t.id.clone(),
                                });
                            }
                            if !t.is_builtin() && ui.button("Delete…").clicked() {
                                delete = Some(Modal::DeleteTemplate {
                                    id: t.id.clone(),
                                    name: t.meta.name.clone(),
                                });
                            }
                        },
                    );
                }
                ui.add_space(gap);
            }
        });
    if let Some(m) = delete {
        st.modal = Some(m);
    }
    if let Some(order) = reorder {
        match sh.store.set_template_order(&order) {
            Ok(()) => st.templates = sh.store.templates(),
            Err(e) => sh.toasts.error(format!("Could not save the order: {e}")),
        }
    }
}

/// `ids` with `what` moved next to `target`: just after it when `after`,
/// otherwise just before it.
fn moved(ids: &[String], what: &str, target: &str, after: bool) -> Vec<String> {
    let mut out: Vec<String> = ids.iter().filter(|id| *id != what).cloned().collect();
    if !ids.iter().any(|id| id == what) {
        return ids.to_vec();
    }
    let at = match out.iter().position(|id| id == target) {
        Some(i) if after => i + 1,
        Some(i) => i,
        None => return ids.to_vec(),
    };
    out.insert(at, what.to_string());
    out
}

fn modals(st: &mut HomeState, ctx: &egui::Context, sh: &mut Shared, c: &Colors) -> Option<String> {
    let Some(modal) = &mut st.modal else {
        return None;
    };
    let mut ok = false;
    let mut close = false;
    let templates = st.templates.clone();
    let resp = egui::Modal::new(egui::Id::unique("home-modal")).show(ctx, |ui| {
        ui.set_width(440.0);
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        match modal {
            Modal::NewProject { name, template } => {
                ui.heading("New project");
                // Up/Down pick the template while the name field keeps focus.
                let (down, up) = ui.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown), i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)));
                if (down || up) && !templates.is_empty() {
                    let cur = templates.iter().position(|t| t.id == *template).unwrap_or(0);
                    let next = if down { (cur + 1).min(templates.len() - 1) } else { cur.saturating_sub(1) };
                    *template = templates[next].id.clone();
                }
                ui.label("Project name");
                let r = ui.add(egui::TextEdit::singleline(name).hint_text("My paper").desired_width(f32::INFINITY));
                r.request_focus();
                ui.add_space(8.0);
                ui.label("Template");
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for t in &templates {
                        let sel = *template == t.id;
                        let text = RichText::new(format!("{}{}", t.meta.name, if t.is_builtin() { "" } else { "  (yours)" })).color(if sel { c.on_accent } else { c.fg });
                        let b = egui::Button::new(text).fill(if sel { c.accent } else { Color32::TRANSPARENT }).stroke(egui::Stroke::NONE).min_size(egui::vec2(ui.available_width(), 24.0));
                        let r = ui.add(b).on_hover_text(&t.meta.description);
                        if r.clicked() {
                            *template = t.id.clone();
                        }
                        if sel && (down || up) {
                            r.scroll_to_me(None);
                        }
                    }
                });
                if let Some(t) = templates.iter().find(|t| t.id == *template) {
                    ui.add_space(4.0);
                    ui.label(RichText::new(&t.meta.description).small().color(c.dim));
                }
                ui.label(RichText::new("↑ ↓ choose a template · Enter creates").small().color(c.faint));
                ok = enter;
            }
            Modal::Rename { name, .. } => {
                ui.heading("Rename project");
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                r.request_focus();
                ok = enter && !name.trim().is_empty();
            }
            Modal::Copy { name, .. } => {
                ui.heading("Copy project");
                ui.label(RichText::new("The copy gets the current files and its own fresh history.").color(c.dim));
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                r.request_focus();
                ok = enter && !name.trim().is_empty();
            }
            Modal::Tags { tags, input, .. } => {
                ui.heading("Tags");
                ui.horizontal_wrapped(|ui| {
                    let mut remove = None;
                    for (i, t) in tags.iter().enumerate() {
                        if tag_chip(ui, c, &sh.settings.tag_colors, t, &format!("{t}  ✖")).on_hover_text("Remove").clicked() {
                            remove = Some(i);
                        }
                    }
                    if let Some(i) = remove {
                        tags.remove(i);
                    }
                    if tags.is_empty() {
                        ui.label(RichText::new("No tags yet").color(c.dim));
                    }
                });
                ui.add_space(6.0);
                let r = ui.add(egui::TextEdit::singleline(input).hint_text("Add a tag and press Enter").desired_width(f32::INFINITY));
                r.request_focus();
                if enter {
                    let t = input.trim().to_string();
                    if t.is_empty() {
                        ok = true;
                    } else {
                        if !tags.contains(&t) {
                            tags.push(t);
                        }
                        input.clear();
                    }
                }
                let existing: Vec<String> = sh.store.all_tags(&st.projects).into_iter().map(|(t, _)| t).filter(|t| !tags.contains(t)).collect();
                if !existing.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Existing tags").small().color(c.dim));
                    ui.horizontal_wrapped(|ui| {
                        for t in existing {
                            if tag_chip(ui, c, &sh.settings.tag_colors, &t, &t).clicked() {
                                tags.push(t);
                            }
                        }
                    });
                }
            }
            Modal::SaveTemplate { name, desc, .. } => {
                ui.heading("Save as template");
                ui.label("Name");
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                if ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                ui.label("Description");
                ui.add(egui::TextEdit::multiline(desc).desired_rows(2).desired_width(f32::INFINITY));
            }
            Modal::DeleteForever { name, .. } => {
                ui.heading("Delete forever?");
                ui.label(format!("\"{name}\" and its entire history will be deleted from disk. This cannot be undone."));
            }
            Modal::DeleteTemplate { name, .. } => {
                ui.heading("Delete template?");
                ui.label(format!("The template \"{name}\" will be deleted. Projects made from it are not affected."));
            }
            Modal::EmptyTrash => {
                ui.heading("Empty the trash?");
                ui.label("All projects in the trash and their histories will be deleted from disk. This cannot be undone.");
            }
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let (label, danger) = match modal {
                Modal::NewProject { .. } => ("Create", false),
                Modal::Copy { .. } => ("Copy", false),
                Modal::Tags { .. } => ("Save", false),
                Modal::SaveTemplate { .. } => ("Save template", false),
                Modal::DeleteForever { .. } | Modal::DeleteTemplate { .. } | Modal::EmptyTrash => ("Delete", true),
                Modal::Rename { .. } => ("Rename", false),
            };
            let fill = if danger { c.error } else { c.accent };
            if ui.add(egui::Button::new(RichText::new(label).color(crate::theme::Palette::on(fill))).fill(fill)).clicked() {
                ok = true;
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    if resp.should_close() && !ok {
        close = true;
    }
    let mut open = None;
    if ok {
        let modal = st.modal.take().unwrap();
        match modal {
            Modal::NewProject { name, template } => match sh.store.create(&name, &template) {
                Ok(mut p) => {
                    if template == "builtin-blank" || template.starts_with("builtin-") {
                        p.meta.engine = sh.settings.default_engine;
                        let _ = p.save_meta();
                    }
                    open = Some(p.id);
                }
                Err(e) => sh
                    .toasts
                    .error(format!("Could not create the project: {e}")),
            },
            Modal::Rename { id, name } => {
                let _ = mutate(sh.store, &id, |p| p.meta.name = name.trim().to_string());
            }
            Modal::Copy { id, name } => {
                if let Some(src) = sh.store.get(&id) {
                    match sh.store.copy(&src, name.trim()) {
                        Ok(_) => sh.toasts.success(format!("Created \"{}\"", name.trim())),
                        Err(e) => sh.toasts.error(format!("Copy failed: {e}")),
                    }
                }
            }
            Modal::Tags {
                id,
                mut tags,
                input,
            } => {
                let t = input.trim().to_string();
                if !t.is_empty() && !tags.contains(&t) {
                    tags.push(t);
                }
                let _ = mutate(sh.store, &id, |p| p.meta.tags = tags);
            }
            Modal::SaveTemplate { id, name, desc } => {
                if let Some(p) = sh.store.get(&id) {
                    match sh.store.save_as_template(&p, &name, &desc) {
                        Ok(t) => sh
                            .toasts
                            .success(format!("Saved template \"{}\"", t.meta.name)),
                        Err(e) => sh.toasts.error(format!("Could not save the template: {e}")),
                    }
                }
            }
            Modal::DeleteForever { id, name } => {
                if let Some(p) = sh.store.get(&id) {
                    match sh.store.delete_forever(&p) {
                        Ok(()) => sh.toasts.info(format!("Deleted \"{name}\"")),
                        Err(e) => sh.toasts.error(format!("Delete failed: {e}")),
                    }
                }
            }
            Modal::DeleteTemplate { id, name } => {
                if let Some(t) = sh.store.templates().into_iter().find(|t| t.id == id) {
                    match sh.store.delete_template(&t) {
                        Ok(()) => sh.toasts.info(format!("Deleted template \"{name}\"")),
                        Err(e) => sh.toasts.error(format!("Delete failed: {e}")),
                    }
                }
            }
            Modal::EmptyTrash => {
                for p in sh.store.list().into_iter().filter(|p| p.meta.trashed) {
                    if let Err(e) = sh.store.delete_forever(&p) {
                        sh.toasts
                            .error(format!("Could not delete \"{}\": {e}", p.meta.name));
                    }
                }
            }
        }
        st.reload(sh.store);
    } else if close {
        st.modal = None;
    }
    open
}

#[cfg(test)]
mod import_ui_tests {
    use super::*;
    use crate::app::{ToastKind, Toasts};
    use crate::config::Settings;
    use crate::theme::{DesktopLook, Palette};
    use std::io::Write;

    struct Rig {
        ctx: egui::Context,
        _dir: tempfile::TempDir,
        dir: std::path::PathBuf,
        store: Store,
        settings: Settings,
        toasts: Toasts,
        colors: Colors,
        look: DesktopLook,
        tx: std::sync::mpsc::Sender<JobMsg>,
        _rx: std::sync::mpsc::Receiver<JobMsg>,
        show_settings: bool,
        home: HomeState,
        library: crate::library::Library,
        refs: crate::refs_view::RefsState,
        live: crate::live::Live,
    }

    impl Rig {
        fn new() -> Self {
            let d = tempfile::tempdir().unwrap();
            let dir = d.path().to_path_buf();
            let store = Store::open(dir.join("data")).unwrap();
            let palette = Palette::fallback();
            let (tx, rx) = std::sync::mpsc::channel();
            let home = HomeState::new(&store);
            let library = crate::library::Library::load(dir.join("library.bib"));
            Rig {
                ctx: egui::Context::default(),
                _dir: d,
                dir,
                store,
                settings: Settings::default(),
                toasts: Toasts::default(),
                colors: Colors::from_palette(&palette),
                look: DesktopLook {
                    theme_name: "Test".into(),
                    palette,
                    font_family: String::new(),
                    font_file: None,
                    base_size: 14.0,
                    rounding: 0,
                },
                tx,
                _rx: rx,
                show_settings: false,
                home,
                library,
                refs: Default::default(),
                live: Default::default(),
            }
        }

        /// One frame; returns the project the home screen asks to open.
        fn frame(&mut self, dropped: Vec<std::path::PathBuf>) -> Option<String> {
            self.frame_with(dropped, Vec::new())
        }

        /// A frame with a key press (and, for a letter, its text, as the
        /// keyboard sends both).
        fn key(&mut self, key: egui::Key) {
            self.key_with(key, Default::default());
        }

        fn key_with(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
            let mut events = vec![egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            }];
            let name = key.name();
            if name.len() == 1 && !modifiers.ctrl {
                let t = if modifiers.shift {
                    name.to_string()
                } else {
                    name.to_lowercase()
                };
                events.push(egui::Event::Text(t));
            }
            self.frame_with(Vec::new(), events);
            self.frame(Vec::new());
        }

        /// A frame with typed text, e.g. `3j` or `?`.
        fn typed(&mut self, text: &str) {
            for ch in text.chars() {
                self.frame_with(Vec::new(), vec![egui::Event::Text(ch.to_string())]);
            }
            self.frame(Vec::new());
        }

        fn frame_with(
            &mut self,
            dropped: Vec<std::path::PathBuf>,
            events: Vec<egui::Event>,
        ) -> Option<String> {
            let input = egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                dropped_files: dropped
                    .into_iter()
                    .map(|p| std::sync::Arc::new(TestDrop(p)) as egui::DroppedFileHandle)
                    .collect(),
                ..Default::default()
            };
            let mut open = None;
            let mut out = self.ctx.run_ui(input, |ui| {
                let mut sh = Shared {
                    colors: &self.colors,
                    look: &self.look,
                    settings: &mut self.settings,
                    settings_changed: false,
                    store: &self.store,
                    toasts: &mut self.toasts,
                    jobs: &self.tx,
                    show_settings: &mut self.show_settings,
                    library: &mut self.library,
                    refs: &mut self.refs,
                    live: &mut self.live,
                };
                open = home_ui(&mut self.home, ui, &mut sh);
            });
            out.textures_delta.clear();
            open
        }

        /// Run frames until the running import is done.
        fn settle(&mut self) -> Option<String> {
            for _ in 0..500 {
                if let Some(id) = self.frame(Vec::new()) {
                    return Some(id);
                }
                if self.home.import_rx.is_none() {
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("the import never finished");
        }

        fn zip(&self, name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
            let path = self.dir.join(name);
            let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for (n, body) in files {
                z.start_file(*n, zip::write::SimpleFileOptions::default())
                    .unwrap();
                z.write_all(body.as_bytes()).unwrap();
            }
            z.finish().unwrap();
            path
        }

        fn toasts(&self, kind: ToastKind) -> Vec<String> {
            self.toasts
                .0
                .iter()
                .filter(|t| t.kind == kind)
                .map(|t| t.text.clone())
                .collect()
        }
    }

    /// A file dropped onto the window, as the windowing backend reports it.
    #[derive(Debug)]
    struct TestDrop(std::path::PathBuf);
    impl egui::DroppedFile for TestDrop {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            std::fs::read(&self.0).map_err(|e| e.to_string())
        }
    }

    const DOC: &str = "\\documentclass{article}\n\\begin{document}\nx\n\\end{document}\n";

    #[test]
    fn the_references_page_takes_the_keyboard() {
        let mut r = Rig::new();
        std::fs::write(
            r.dir.join("library.bib"),
            "@book{knuth1984, author={Knuth, Donald}, title={The TeXbook}, year={1984}}\n",
        )
        .unwrap();
        r.library = crate::library::Library::load(r.dir.join("library.bib"));
        r.store.create("A", "builtin-blank").unwrap();
        r.home.reload(&r.store);
        r.home.filter = Filter::References;
        r.refs.opened(false);
        r.frame(Vec::new());
        // Typing goes to the search box, not to the project list's keys
        // (n would start a new project).
        r.frame_with(Vec::new(), vec![egui::Event::Text("knuth n".into())]);
        r.frame(Vec::new());
        assert_eq!(r.refs.search_text(), "knuth n");
        assert!(r.home.modal.is_none());
        assert!(r.home.filter == Filter::References);
    }

    /// Projects named `names`, the first the newest (so the list shows
    /// them in this order).
    fn projects(r: &mut Rig, names: &[&str]) -> Vec<String> {
        let mut ids = Vec::new();
        for (k, name) in names.iter().enumerate() {
            let mut p = r.store.create(name, "builtin-blank").unwrap();
            p.meta.modified = 10_000 - k as i64;
            p.save_meta().unwrap();
            ids.push(p.id);
        }
        r.home.reload(&r.store);
        r.frame(Vec::new());
        ids
    }

    fn names(r: &Rig) -> Vec<String> {
        r.home
            .visible()
            .iter()
            .map(|p| p.meta.name.clone())
            .collect()
    }

    #[test]
    fn vim_keys_move_count_and_jump_in_the_project_list() {
        let mut r = Rig::new();
        let all: Vec<String> = (0..12).map(|i| format!("P{i}")).collect();
        let refs: Vec<&str> = all.iter().map(|s| s.as_str()).collect();
        projects(&mut r, &refs);
        assert_eq!(r.home.selected, 0);
        r.typed("3j");
        assert_eq!(r.home.selected, 3);
        r.typed("k");
        assert_eq!(r.home.selected, 2);
        r.typed("G");
        assert_eq!(r.home.selected, 11);
        r.typed("gg");
        assert_eq!(r.home.selected, 0);
        r.typed("5G");
        assert_eq!(r.home.selected, 4);
        r.typed("2gg");
        assert_eq!(r.home.selected, 1);
        r.key_with(egui::Key::D, egui::Modifiers::CTRL);
        assert_eq!(r.home.selected, 6);
        r.key_with(egui::Key::U, egui::Modifiers::CTRL);
        assert_eq!(r.home.selected, 1);
        // Past the end stops at the end.
        r.typed("99j");
        assert_eq!(r.home.selected, 11);
        // The usual keys work too.
        r.key(egui::Key::Home);
        assert_eq!(r.home.selected, 0);
        r.key(egui::Key::ArrowDown);
        assert_eq!(r.home.selected, 1);
        r.key(egui::Key::End);
        assert_eq!(r.home.selected, 11);
        // A half-typed g is dropped by another key.
        r.typed("gk");
        assert_eq!(r.home.selected, 11);
        r.typed("k");
        assert_eq!(r.home.selected, 10);
    }

    #[test]
    fn vim_keys_trash_archive_restore_and_change_pages() {
        let mut r = Rig::new();
        projects(&mut r, &["B", "A"]);
        assert_eq!(names(&r), ["B", "A"]);
        // dd: to the trash.
        r.typed("dd");
        assert_eq!(names(&r), ["A"]);
        // a: archive.
        r.typed("a");
        assert_eq!(names(&r), Vec::<String>::new());
        // gt: the next page, Archived; a there unarchives.
        r.typed("gt");
        assert!(r.home.filter == Filter::Archived);
        assert_eq!(names(&r), ["A"]);
        r.typed("a");
        assert_eq!(names(&r), Vec::<String>::new());
        // Trash: u restores, D asks before deleting for good.
        r.typed("gt");
        assert!(r.home.filter == Filter::Trash);
        assert_eq!(names(&r), ["B"]);
        r.typed("D");
        assert!(matches!(r.home.modal, Some(Modal::DeleteForever { .. })));
        r.home.modal = None;
        r.frame(Vec::new());
        r.typed("u");
        assert_eq!(names(&r), Vec::<String>::new());
        // Round the pages and back to All Projects.
        r.typed("gt");
        assert!(r.home.filter == Filter::Templates);
        r.typed("gT");
        assert!(r.home.filter == Filter::Trash);
        r.typed("gT");
        r.typed("gT");
        assert!(r.home.filter == Filter::All);
        assert_eq!(names(&r), ["B", "A"]);
        // yy: make a copy; r: rename; t: tags.
        r.typed("yy");
        assert!(matches!(&r.home.modal, Some(Modal::Copy { name, .. }) if name == "Copy of B"));
        r.home.modal = None;
        r.frame(Vec::new());
        r.typed("r");
        assert!(matches!(&r.home.modal, Some(Modal::Rename { name, .. }) if name == "B"));
        r.home.modal = None;
        r.frame(Vec::new());
        r.typed("t");
        assert!(matches!(r.home.modal, Some(Modal::Tags { .. })));
        r.home.modal = None;
        r.frame(Vec::new());
        // A dialog takes the keys: j does not move the list behind it.
        r.typed("n");
        assert!(matches!(r.home.modal, Some(Modal::NewProject { .. })));
        r.typed("j");
        assert_eq!(r.home.selected, 0);
    }

    #[test]
    fn question_mark_shows_the_keys() {
        let mut r = Rig::new();
        projects(&mut r, &["A", "B"]);
        r.typed("?");
        assert!(r.home.show_keys);
        // While it is open, the list keys wait.
        r.typed("j");
        assert_eq!(r.home.selected, 0);
        assert!(r.home.show_keys);
        r.typed("?");
        assert!(!r.home.show_keys);
        r.key(egui::Key::F1);
        assert!(r.home.show_keys);
        r.key(egui::Key::Escape);
        assert!(!r.home.show_keys);
    }

    #[test]
    fn without_vim_the_project_list_uses_the_usual_keys() {
        let mut r = Rig::new();
        r.settings.vim_mode = false;
        projects(&mut r, &["B", "A"]);
        // Letters do nothing.
        r.key(egui::Key::J);
        r.typed("ddG");
        assert_eq!((r.home.selected, names(&r).len()), (0, 2));
        r.key(egui::Key::ArrowDown);
        assert_eq!(r.home.selected, 1);
        r.key(egui::Key::F2);
        assert!(matches!(&r.home.modal, Some(Modal::Rename { name, .. }) if name == "A"));
        r.home.modal = None;
        r.frame(Vec::new());
        r.key(egui::Key::Delete);
        assert_eq!(names(&r), ["B"]);
        r.key_with(egui::Key::N, egui::Modifiers::CTRL);
        assert!(matches!(r.home.modal, Some(Modal::NewProject { .. })));
        r.home.modal = None;
        r.frame(Vec::new());
        // Ctrl+F goes to the search box.
        r.key_with(egui::Key::F, egui::Modifiers::CTRL);
        assert!(r.ctx.memory(|m| m.focused().is_some()));
    }

    #[test]
    fn pinned_projects_stay_at_the_top() {
        let mut r = Rig::new();
        // Three projects, modified in the order A (oldest), B, C (newest).
        let mut ids = Vec::new();
        for (k, name) in ["A", "B", "C"].iter().enumerate() {
            let mut p = r.store.create(name, "builtin-blank").unwrap();
            p.meta.modified = 1_000 + k as i64;
            p.save_meta().unwrap();
            ids.push(p.id);
        }
        r.home.reload(&r.store);
        r.frame(Vec::new());
        let names = |r: &Rig| -> Vec<String> {
            r.home
                .visible()
                .iter()
                .map(|p| p.meta.name.clone())
                .collect()
        };
        assert_eq!(names(&r), ["C", "B", "A"]);
        // Select A and press p.
        r.key(egui::Key::J);
        r.key(egui::Key::J);
        assert_eq!(r.home.selected, 2);
        r.key(egui::Key::P);
        assert_eq!(names(&r), ["A", "C", "B"]);
        // The selection follows the project; pinning is not an edit.
        assert_eq!(r.home.selected, 0);
        let a = r.store.get(&ids[0]).unwrap();
        assert!(a.meta.pinned);
        assert_eq!(a.meta.modified, 1_000);
        // Pinned first in every order; several pinned keep that order.
        r.home.sort = Sort::Name;
        assert_eq!(names(&r), ["A", "B", "C"]);
        mutate(&r.store, &ids[2], |p| p.meta.pinned = true).unwrap();
        r.home.reload(&r.store);
        assert_eq!(names(&r), ["A", "C", "B"]);
        r.home.sort = Sort::Modified;
        assert_eq!(names(&r), ["C", "A", "B"]);
        // p again unpins.
        r.home.selected = 1;
        r.key(egui::Key::P);
        assert!(!r.store.get(&ids[0]).unwrap().meta.pinned);
        assert_eq!(names(&r), ["C", "B", "A"]);
        // Older project.toml files without the field load unpinned.
        let meta: crate::project::ProjectMeta =
            toml::from_str("name = \"Old\"\ncreated = 1\nmodified = 1\n").unwrap();
        assert!(!meta.pinned);
    }

    #[test]
    fn dropping_one_zip_imports_and_opens_it() {
        let mut r = Rig::new();
        let z = r.zip("Paper.zip", &[("main.tex", DOC)]);
        assert_eq!(r.frame(vec![z]), None);
        let id = r.settle().expect("a single import opens the project");
        let p = r.store.get(&id).unwrap();
        assert_eq!(p.meta.name, "Paper");
        assert!(p.files_dir().join("main.tex").is_file());
        assert_eq!(
            r.toasts(ToastKind::Success),
            vec!["Imported \"Paper\" (1 file)"]
        );
        assert!(
            r.home.projects.iter().any(|q| q.id == id),
            "the list was reloaded"
        );
    }

    #[test]
    fn dropping_several_zips_stays_home_and_reports_each() {
        let mut r = Rig::new();
        let a = r.zip("A.zip", &[("main.tex", DOC)]);
        let b = r.zip("B.zip", &[("a.png", "x")]);
        let c = r.zip("C.zip", &[("x/main.tex", DOC), ("x/y.tex", "y")]);
        let notes = r.dir.join("notes.txt");
        std::fs::write(&notes, "x").unwrap();
        r.frame(vec![a, b, c, notes]);
        assert_eq!(r.settle(), None);
        let mut names: Vec<_> = r.store.list().into_iter().map(|p| p.meta.name).collect();
        names.sort();
        assert_eq!(names, vec!["A", "C"]);
        assert_eq!(r.toasts(ToastKind::Success).len(), 2);
        let errors = r.toasts(ToastKind::Error);
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0].starts_with("Could not import B.zip"),
            "{errors:?}"
        );
        assert!(
            r.toasts(ToastKind::Info)
                .iter()
                .any(|t| t.contains("Only .zip files"))
        );
    }

    #[test]
    fn dropped_change_files_make_projects_or_wait_to_be_merged() {
        if !crate::git::available() {
            return;
        }
        let mut r = Rig::new();
        // Someone else's project, sent as a change file.
        let theirs = Store::open(r.dir.join("theirs")).unwrap();
        let p = theirs.create("Their Paper", "builtin-blank").unwrap();
        let file = crate::share::export(&p, &r.dir).unwrap();
        r.frame(vec![file.clone()]);
        let id = r.settle().expect("a single import opens");
        assert_eq!(r.store.get(&id).unwrap().meta.name, "Their Paper");
        assert!(
            r.toasts(ToastKind::Success)
                .iter()
                .any(|t| t.contains("change file")),
            "{:?}",
            r.toasts(ToastKind::Success)
        );
        assert_eq!(r.home.take_changes(&id), None);
        // The same file again belongs to that project: it opens, with the
        // file waiting to be merged.
        r.frame(vec![file.clone()]);
        assert_eq!(r.settle(), Some(id.clone()));
        assert_eq!(r.store.list().len(), 1);
        assert_eq!(r.home.take_changes("another-project"), None);
        assert_eq!(r.home.take_changes(&id), Some(file));
        assert_eq!(r.home.take_changes(&id), None);
    }
}

#[cfg(test)]
mod tag_color_tests {
    use super::*;

    fn colors() -> Colors {
        Colors::from_palette(&crate::theme::Palette::fallback())
    }

    #[test]
    fn chosen_tag_colors_win_over_automatic_ones() {
        let c = colors();
        let mut chosen = TagColors::new();
        let auto = tag_color(&c, &chosen, "thesis");
        assert_eq!(auto, auto_tag_color(&c, "thesis"));
        chosen.insert("thesis".into(), "#ff8000".into());
        assert_eq!(
            tag_color(&c, &chosen, "thesis"),
            Color32::from_rgb(255, 128, 0)
        );
        chosen.insert("thesis".into(), "blue".into());
        assert_eq!(tag_color(&c, &chosen, "thesis"), c.syn_section);
        // Every theme name resolves; a bad value falls back to automatic.
        for (k, _) in THEME_TAG_COLORS {
            assert!(named_color(&c, k).is_some(), "{k}");
        }
        for bad in ["#12345", "#gggggg", "purple", "", "123456"] {
            chosen.insert("thesis".into(), bad.into());
            assert_eq!(tag_color(&c, &chosen, "thesis"), auto, "{bad}");
        }
        assert_eq!(to_hex(Color32::from_rgb(1, 171, 255)), "#01abff");
        assert_eq!(parse_hex("#01ABff"), Some(Color32::from_rgb(1, 171, 255)));
    }
}

// ------------------------------------------------------------ keys

/// What a key does in the project list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListKey {
    Down(usize),
    Up(usize),
    Top,
    Bottom,
    /// To the n-th project (`5G`).
    Go(usize),
    Open,
    Search,
    Escape,
    New,
    Import,
    Pin,
    Rename,
    Tags,
    Copy,
    Archive,
    Trash,
    Restore,
    DeleteForever,
    NextFilter,
    PrevFilter,
    Help,
}

/// The pages `gt` and `gT` go through.
const FILTER_CYCLE: [Filter; 5] = [
    Filter::All,
    Filter::Archived,
    Filter::Trash,
    Filter::Templates,
    Filter::References,
];

/// Rows that Page Down and Ctrl+F move; Ctrl+D moves half.
const PAGE: usize = 10;

/// A count (`3j`) and a key waiting for its second half (`g`, `d`, `y`).
#[derive(Default)]
struct ListKeys {
    count: Option<usize>,
    pending: Option<char>,
}

impl ListKeys {
    fn parse(&mut self, events: &[egui::Event], vim: bool) -> Vec<ListKey> {
        use egui::Key as K;
        let mut out = Vec::new();
        for ev in events {
            match ev {
                egui::Event::Text(t) if vim => {
                    for ch in t.chars() {
                        if let Some(d) = ch.to_digit(10)
                            && (d > 0 || self.count.is_some())
                        {
                            let n = self.count.unwrap_or(0).saturating_mul(10);
                            self.count = Some(n.saturating_add(d as usize).min(1_000_000));
                            continue;
                        }
                        let count = self.count.take();
                        let n = count.unwrap_or(1);
                        let k = match (self.pending.take(), ch) {
                            (Some('g'), 'g') => Some(count.map_or(ListKey::Top, ListKey::Go)),
                            (Some('g'), 't') => Some(ListKey::NextFilter),
                            (Some('g'), 'T') => Some(ListKey::PrevFilter),
                            (Some('d'), 'd') => Some(ListKey::Trash),
                            (Some('y'), 'y') => Some(ListKey::Copy),
                            // Anything else cancels a half-typed key.
                            (Some(_), _) => None,
                            (None, 'g' | 'd' | 'y') => {
                                self.pending = Some(ch);
                                self.count = count;
                                None
                            }
                            (None, 'j') => Some(ListKey::Down(n)),
                            (None, 'k') => Some(ListKey::Up(n)),
                            (None, 'G') => Some(count.map_or(ListKey::Bottom, ListKey::Go)),
                            (None, 'o' | 'l') => Some(ListKey::Open),
                            (None, '/') => Some(ListKey::Search),
                            (None, 'n') => Some(ListKey::New),
                            (None, 'i') => Some(ListKey::Import),
                            (None, 'p') => Some(ListKey::Pin),
                            (None, 'r') => Some(ListKey::Rename),
                            (None, 't') => Some(ListKey::Tags),
                            (None, 'a') => Some(ListKey::Archive),
                            (None, 'u') => Some(ListKey::Restore),
                            (None, 'D') => Some(ListKey::DeleteForever),
                            (None, '?') => Some(ListKey::Help),
                            _ => None,
                        };
                        out.extend(k);
                    }
                }
                egui::Event::Text(t) => {
                    if t.contains('?') {
                        out.push(ListKey::Help);
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let ctrl = modifiers.ctrl && !modifiers.alt;
                    let k = match key {
                        K::D if ctrl && vim => Some(ListKey::Down(PAGE / 2)),
                        K::U if ctrl && vim => Some(ListKey::Up(PAGE / 2)),
                        K::F if ctrl && vim => Some(ListKey::Down(PAGE)),
                        K::B if ctrl && vim => Some(ListKey::Up(PAGE)),
                        K::F if ctrl => Some(ListKey::Search),
                        K::N if ctrl => Some(ListKey::New),
                        K::O if ctrl && !vim => Some(ListKey::Import),
                        _ if ctrl => None,
                        K::ArrowDown => Some(ListKey::Down(1)),
                        K::ArrowUp => Some(ListKey::Up(1)),
                        K::PageDown => Some(ListKey::Down(PAGE)),
                        K::PageUp => Some(ListKey::Up(PAGE)),
                        K::Home => Some(ListKey::Top),
                        K::End => Some(ListKey::Bottom),
                        K::Enter => Some(ListKey::Open),
                        K::Delete => Some(ListKey::Trash),
                        K::F2 => Some(ListKey::Rename),
                        K::F1 => Some(ListKey::Help),
                        K::Escape => Some(ListKey::Escape),
                        _ => None,
                    };
                    if k.is_some() {
                        self.count = None;
                        self.pending = None;
                    }
                    out.extend(k);
                }
                _ => {}
            }
        }
        out
    }
}

/// The keys of the project list, for `?`.
fn keys_help(ctx: &egui::Context, c: &Colors, vim: bool, toggle: bool, open: &mut bool) {
    let rows: &[(&str, &str)] = if vim {
        &[
            ("j  k  ↓  ↑", "Move down, up (3j: three)"),
            ("gg  G  5G", "First, last, fifth project"),
            ("Ctrl+D  Ctrl+U", "Half a page down, up"),
            ("Enter  o  l", "Open"),
            ("/", "Search"),
            ("n", "New project"),
            ("i", "Import a .zip or change file"),
            ("p", "Pin or unpin"),
            ("r  t", "Rename, edit tags"),
            ("yy", "Make a copy"),
            ("a", "Archive or unarchive"),
            ("dd  Delete", "Move to the trash"),
            ("u  D", "In the trash: restore, delete forever"),
            ("gt  gT", "Next, previous page (Archived, Trash…)"),
            ("?", "These keys"),
        ]
    } else {
        &[
            ("↓  ↑", "Move down, up"),
            ("Home  End", "First, last project"),
            ("Page Down  Page Up", "A page down, up"),
            ("Enter", "Open"),
            ("Ctrl+F", "Search"),
            ("Ctrl+N", "New project"),
            ("Ctrl+O", "Import a .zip or change file"),
            ("F2", "Rename"),
            ("Delete", "Move to the trash (in the trash: delete forever)"),
            ("F1  ?", "These keys"),
        ]
    };
    let resp = egui::Modal::new(egui::Id::unique("home-keys")).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.label(RichText::new("Keys").heading().color(c.bright));
        ui.label(
            RichText::new(if vim {
                "Vim key bindings are on (Settings → Editor)."
            } else {
                "Vim key bindings are off (Settings → Editor)."
            })
            .small()
            .color(c.dim),
        );
        ui.add_space(6.0);
        egui::Grid::new("home-keys-grid")
            .num_columns(2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                for (k, what) in rows {
                    ui.label(RichText::new(*k).monospace().color(c.accent));
                    ui.label(RichText::new(*what).color(c.fg));
                    ui.end_row();
                }
            });
        ui.add_space(8.0);
        if ui.button("Close").clicked() {
            *open = false;
        }
    });
    let again = ctx.input(|i| {
        i.events
            .iter()
            .any(|e| matches!(e, egui::Event::Text(t) if t.contains('?')))
            || i.key_pressed(egui::Key::F1)
    });
    if resp.should_close() || (toggle && again) {
        *open = false;
    }
}

#[cfg(test)]
mod template_order_tests {
    use super::*;

    #[test]
    fn moving_a_template_next_to_another() {
        let ids: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(moved(&ids, "d", "a", false), v(&["d", "a", "b", "c"]));
        assert_eq!(moved(&ids, "a", "d", true), v(&["b", "c", "d", "a"]));
        assert_eq!(moved(&ids, "a", "c", false), v(&["b", "a", "c", "d"]));
        assert_eq!(moved(&ids, "c", "a", true), v(&["a", "c", "b", "d"]));
        // Onto itself, or with an id that is not there: nothing moves.
        assert_eq!(moved(&ids, "b", "b", true), ids);
        assert_eq!(moved(&ids, "x", "a", false), ids);
        assert_eq!(moved(&ids, "a", "x", false), ids);
    }
}
