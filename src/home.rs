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
        };
        s.reload(store);
        s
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
                Filter::Templates => false,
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
        v
    }
}

/// A stable accent-derived color per tag name.
fn tag_color(c: &Colors, tag: &str) -> Color32 {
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

fn tag_chip(ui: &mut egui::Ui, c: &Colors, tag: &str) -> egui::Response {
    let col = tag_color(c, tag);
    let b = egui::Button::new(RichText::new(tag).small().color(col))
        .fill(mix(c.bg, col, 0.12))
        .stroke(egui::Stroke::new(1.0, mix(c.bg, col, 0.5)))
        .corner_radius(8.0);
    ui.add(b)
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
                        let col = tag_color(&c, &t);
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
                        if ui.add(b).clicked() {
                            st.filter = Filter::Tag(t.clone());
                            st.selected = 0;
                        }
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

    // ------------------------------------------------------------------ main
    egui::CentralPanel::default_margins()
        .frame(
            egui::Frame::new()
                .fill(c.bg)
                .inner_margin(egui::Margin::symmetric(28, 20)),
        )
        .show(ui, |ui| {
            if st.filter == Filter::Templates {
                templates_ui(st, ui, sh, &c);
                return;
            }
            let title = match &st.filter {
                Filter::All => "All Projects".to_string(),
                Filter::Archived => "Archived Projects".to_string(),
                Filter::Trash => "Trash".to_string(),
                Filter::Tag(t) => format!("Tag: {t}"),
                Filter::Templates => unreachable!(),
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
                    .hint_text("🔍  Search projects and tags   ( / )")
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
            let typing = ui.ctx().memory(|m| m.focused().is_some());
            if !typing && st.modal.is_none() && !*sh.show_settings {
                let (down, up, enter, slash, n) = ui.input(|i| {
                    (
                        i.key_pressed(egui::Key::J) || i.key_pressed(egui::Key::ArrowDown),
                        i.key_pressed(egui::Key::K) || i.key_pressed(egui::Key::ArrowUp),
                        i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::O),
                        i.key_pressed(egui::Key::Slash),
                        i.key_pressed(egui::Key::N),
                    )
                });
                if down && st.selected + 1 < list.len() {
                    st.selected += 1;
                }
                if up {
                    st.selected = st.selected.saturating_sub(1);
                }
                if enter
                    && st.filter != Filter::Trash
                    && let Some(p) = list.get(st.selected)
                {
                    open = Some(p.id.clone());
                }
                if slash {
                    st.focus_search = true;
                }
                if n {
                    st.modal = Some(Modal::NewProject {
                        name: String::new(),
                        template: "builtin-blank".into(),
                    });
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
                let (actions, date) = (290.0_f32, 140.0_f32);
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
                        cell(ui, rr, cs[0], 10.0, &mut |ui| {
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
                        cell(ui, rr, cs[1], 10.0, &mut |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for t in &p.meta.tags {
                                if tag_chip(ui, &c, t)
                                    .on_hover_text("Show projects with this tag")
                                    .clicked()
                                {
                                    st.filter = Filter::Tag(t.clone());
                                }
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
                                if ui.small_button("↺ Restore").clicked() {
                                    let _ = mutate(sh.store, &p.id, |p| p.meta.trashed = false);
                                    changed = true;
                                }
                                if ui.small_button("Delete forever").clicked() {
                                    st.modal = Some(Modal::DeleteForever {
                                        id: p.id.clone(),
                                        name: p.meta.name.clone(),
                                    });
                                }
                            } else {
                                if ui
                                    .small_button("Copy")
                                    .on_hover_text("Make a copy")
                                    .clicked()
                                {
                                    st.modal = Some(Modal::Copy {
                                        id: p.id.clone(),
                                        name: format!("Copy of {}", p.meta.name),
                                    });
                                }
                                if ui
                                    .small_button("Zip")
                                    .on_hover_text("Download source (.zip) to ~/Downloads")
                                    .clicked()
                                {
                                    export_zip(p, sh);
                                }
                                if ui
                                    .small_button("PDF")
                                    .on_hover_text("Download PDF to ~/Downloads")
                                    .clicked()
                                {
                                    export_pdf(p, sh);
                                }
                                let (label, tip) = if p.meta.archived {
                                    ("Unarchive", "Move back to your projects")
                                } else {
                                    ("Archive", "Hide from All Projects")
                                };
                                if ui.small_button(label).on_hover_text(tip).clicked() {
                                    let v = !p.meta.archived;
                                    let _ = mutate(sh.store, &p.id, |p| p.meta.archived = v);
                                    sh.toasts.info(if v {
                                        format!("Archived \"{}\"", p.meta.name)
                                    } else {
                                        format!("Moved \"{}\" back to your projects", p.meta.name)
                                    });
                                    changed = true;
                                }
                                if ui
                                    .small_button("🗑")
                                    .on_hover_text("Move to trash")
                                    .clicked()
                                {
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
                        row.container_context_menu(|ui| {
                            if !p.meta.trashed {
                                if ui.button("Open").clicked() {
                                    open = Some(p.id.clone());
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
                        if selected && !row.rect.is_negative() {
                            // Keep the keyboard selection visible.
                            if ui.input(|i| {
                                i.key_pressed(egui::Key::J)
                                    || i.key_pressed(egui::Key::K)
                                    || i.key_pressed(egui::Key::ArrowDown)
                                    || i.key_pressed(egui::Key::ArrowUp)
                            }) {
                                row.scroll_to_me(None);
                            }
                        }
                    }
                });
        });

    if let Some(id) = modals(st, ui.ctx(), sh, &c) {
        open = Some(id);
    }
    if changed {
        st.reload(sh.store);
    }
    open
}

fn templates_ui(st: &mut HomeState, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors) {
    ui.label(RichText::new("Templates").heading().strong());
    ui.label(RichText::new("Start a project from a template. Make your own with “Save as template” on any project.").color(c.dim));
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
                    ui.painter().rect(
                        r,
                        0.0,
                        c.panel,
                        egui::Stroke::new(1.0, c.border),
                        egui::StrokeKind::Inside,
                    );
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
    let _ = sh;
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
                        if tag_chip(ui, c, &format!("{t}  ✖")).on_hover_text("Remove").clicked() {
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
                            if tag_chip(ui, c, &t).clicked() {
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
