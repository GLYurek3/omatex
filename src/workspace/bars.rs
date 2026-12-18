//! The bars around the project: the top bar, the side rail and the
//! compile controls (above the PDF, or in the top bar when no PDF is on
//! screen).
//!
//! The top bar holds what is about the whole project: back to the
//! projects, its name (which gets whatever room is left), the review mode,
//! History, the layout, the live session, Share and Settings. The rail on
//! the left, as in Overleaf, opens the panels: files, review, chat and
//! references.

use super::*;

impl Workspace {
    /// Whether the main window shows the PDF this frame.
    pub(super) fn pdf_on_screen(&self, layout: Layout) -> bool {
        matches!(layout, Layout::Split | Layout::PdfOnly) && self.right == RightPane::Pdf
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn top_bar(
        &mut self,
        ui: &mut egui::Ui,
        sh: &mut Shared,
        ctx: &egui::Context,
        c: &Colors,
        layout: Layout,
        action: &mut WsAction,
        want_layout: &mut Option<Layout>,
    ) {
        let compile_here = !self.pdf_on_screen(layout);
        ui.horizontal(|ui| {
            // Labels when they fit beside the whole name, icons otherwise.
            let name_w = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(
                    self.project.meta.name.clone(),
                    egui::TextStyle::Button.resolve(ui.style()),
                    c.fg,
                )
                .size()
                .x
            });
            let mut right_w = 560.0;
            if layout.swap().is_some() {
                right_w += 130.0;
            }
            if compile_here {
                right_w += 230.0;
            }
            if sh.live.active() {
                right_w += 90.0;
            }
            let compact = ui.available_width() < 130.0 + name_w.min(420.0) + right_w;
            let pick = |full: &'static str, short: &'static str| if compact { short } else { full };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("⚙").on_hover_text("Settings").clicked() {
                    *sh.show_settings = !*sh.show_settings;
                }
                ui.menu_button(pick("⇅ Share", "⇅"), |ui| {
                        ui.label(RichText::new("Work with others").small().color(c.dim));
                        if ui
                            .button("Send changes as a file…")
                            .on_hover_text(
                                "Save this project's versions to a change file in Downloads.\nSend it any way you like; the others get it with Get changes.",
                            )
                            .clicked()
                        {
                            self.send_changes(sh);
                            ui.close();
                        }
                        if ui
                            .button("Get changes from a file…")
                            .on_hover_text(
                                "Merge a change file someone sent you.\nYou can also drop it onto the window.",
                            )
                            .clicked()
                        {
                            self.get_changes(sh, None);
                            ui.close();
                        }
                        ui.separator();
                        ui.label(RichText::new("Live session").small().color(c.dim));
                        if sh.live.is_for(&self.project.id) {
                            if ui.button("Show live session").clicked() {
                                sh.live.window = true;
                                ui.close();
                            }
                        } else if sh.live.active() {
                            ui.add_enabled(false, egui::Button::new("Start live session…"))
                                .on_disabled_hover_text("You are in another live session");
                        } else {
                            if ui
                                .button("Start live session…")
                                .on_hover_text(
                                    "Get an invite code for this project.\nYou choose who comes in; they get a copy of the project.",
                                )
                                .clicked()
                            {
                                let (id, name) =
                                    (self.project.id.clone(), self.project.meta.name.clone());
                                let doc = self.live_doc_now();
                                if let Err(e) =
                                    sh.live.host_session(ctx, sh.settings, &id, &name, doc)
                                {
                                    sh.toasts.error(e);
                                }
                                ui.close();
                            }
                            if ui
                                .button("Join a live session…")
                                .on_hover_text("Join with an invite code someone sent you")
                                .clicked()
                            {
                                sh.live.join = Some(Default::default());
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button("Save as template…").clicked() {
                            self.modal = Some(Modal::SaveTemplate {
                                name: self.project.meta.name.clone(),
                                desc: String::new(),
                            });
                            ui.close();
                        }
                        if ui.button("Open project folder").clicked() {
                            util::open_external(&self.files);
                            ui.close();
                        }
                })
                .response
                .on_hover_text("Work with others: change files and live sessions; save as a template");
                if sh.live.active() {
                    let n = sh.live.peers.len().max(1);
                    let waiting = !sh.live.knocks.is_empty();
                    let text = RichText::new(if compact {
                        "●".to_string()
                    } else {
                        format!("● Live ({n})")
                    })
                    .color(if waiting { c.warning } else { c.success });
                    let tip = if waiting {
                        "Someone is asking to join"
                    } else {
                        "The live session: invite code and who is in it"
                    };
                    if ui.button(text).on_hover_text(tip).clicked() {
                        sh.live.window = !sh.live.window;
                    }
                }
                ui.menu_button(pick("◫ Layout", "◫"), |ui| {
                    ui.label(RichText::new("Layout").small().color(c.dim));
                    for l in Layout::ALL {
                        if ui
                            .selectable_label(layout == l, l.label())
                            .on_hover_text(l.hint())
                            .clicked()
                        {
                            *want_layout = Some(l);
                            ui.close();
                        }
                    }
                    ui.separator();
                    ui.label(
                        RichText::new(":layout split · editor · pdf · window")
                            .small()
                            .color(c.faint),
                    );
                })
                .response
                .on_hover_text(format!("Layout: {}", layout.label()));
                // Editor only and PDF only swap with one click.
                if let Some(other) = layout.swap() {
                    let text = if compact {
                        "⇄".to_string()
                    } else {
                        format!("⇄ {}", other.label())
                    };
                    if ui
                        .button(text)
                        .on_hover_text(format!(
                            "Switch to {} (:layout {})",
                            other.label(),
                            other.short()
                        ))
                        .clicked()
                    {
                        *want_layout = Some(other);
                    }
                }
                if ui
                    .selectable_label(
                        self.right == RightPane::History,
                        pick("🕓 History", "🕓"),
                    )
                    .on_hover_text("Versions: see what changed, restore, commit, branches and tags")
                    .clicked()
                {
                    self.toggle_history();
                }
                ui.separator();
                if compile_here {
                    self.compile_group(ui, sh, c, compact, true);
                    ui.separator();
                }
                self.mode_menu(ui, sh, c, compact);
                // What is left is the name's.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if ui
                        .button(pick("⏴ Projects", "⏴"))
                        .on_hover_text("Back to all projects (:q)")
                        .clicked()
                    {
                        *action = WsAction::Home;
                    }
                    ui.separator();
                    let name = RichText::new(&self.project.meta.name).strong().color(c.fg);
                    let r = ui.add(
                        egui::Label::new(name)
                            .sense(egui::Sense::click())
                            .truncate(),
                    );
                    if r.on_hover_text(format!("{}\nClick to rename", self.project.meta.name))
                        .clicked()
                    {
                        self.modal = Some(Modal::RenameProject {
                            name: self.project.meta.name.clone(),
                        });
                    }
                });
            });
        });
    }

    /// Show History in the PDF's place, or the PDF again.
    pub(super) fn toggle_history(&mut self) {
        self.right = if self.right == RightPane::History {
            RightPane::Pdf
        } else {
            RightPane::History
        };
        if self.right == RightPane::History {
            self.load_history();
        }
    }

    /// Editing, Reviewing or Viewing, as Overleaf's switch.
    fn mode_menu(&mut self, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors, compact: bool) {
        let mode = self.review.mode;
        let (icon, color) = match mode {
            crate::review::Mode::Editing => ("✏", c.fg),
            crate::review::Mode::Reviewing => ("📝", c.success),
            crate::review::Mode::Viewing => ("👁", c.warning),
        };
        let text = if compact {
            format!("{icon} ⏷")
        } else {
            format!("{icon} {} ⏷", mode.label())
        };
        ui.menu_button(RichText::new(text).color(color), |ui| {
            for m in crate::review::Mode::ALL {
                let keys = match m {
                    crate::review::Mode::Reviewing => "  Ctrl+Shift+A",
                    _ => "",
                };
                let r = ui.selectable_label(mode == m, RichText::new(m.label()).strong());
                ui.label(
                    RichText::new(format!("{}{keys}", m.hint()))
                        .small()
                        .color(c.dim),
                );
                ui.add_space(4.0);
                if r.clicked() {
                    self.review_set_mode(sh, m);
                    ui.close();
                }
            }
            ui.separator();
            ui.label(
                RichText::new(":review editing · reviewing · viewing")
                    .small()
                    .color(c.faint),
            );
        })
        .response
        .on_hover_text(format!(
            "{}: {}\nEditing, Reviewing (track changes) or Viewing",
            mode.label(),
            mode.hint()
        ));
    }

    /// Recompile, its menu, the logs and Download PDF: left to right, or
    /// right to left (`rtl`, in the top bar).
    pub(super) fn compile_group(
        &mut self,
        ui: &mut egui::Ui,
        sh: &mut Shared,
        c: &Colors,
        compact: bool,
        rtl: bool,
    ) {
        // The menu sits right next to the button, as one split button.
        let gap = ui.spacing().item_spacing.x;
        if rtl {
            self.download_pdf_button(ui, sh);
            self.log_button(ui, c);
            self.compile_menu(ui, sh, c);
            ui.add_space(1.0 - gap);
            self.recompile_button(ui, c, compact);
        } else {
            self.recompile_button(ui, c, compact);
            ui.add_space(1.0 - gap);
            self.compile_menu(ui, sh, c);
            self.log_button(ui, c);
            self.download_pdf_button(ui, sh);
        }
    }

    fn recompile_button(&mut self, ui: &mut egui::Ui, c: &Colors, compact: bool) {
        let compiling = self.compile_rx.is_some();
        let label = if compiling {
            if compact {
                "⟳".to_string()
            } else {
                format!(
                    "⟳ Compiling… {:.0}s",
                    self.compile_started.elapsed().as_secs_f32()
                )
            }
        } else if compact {
            "▶".to_string()
        } else {
            "▶ Recompile".to_string()
        };
        let btn =
            egui::Button::new(RichText::new(label).color(c.on_accent).strong()).fill(c.accent);
        if ui
            .add(btn)
            .on_hover_text(format!(
                "Compile with {} (Ctrl+Enter · :w compiles too)",
                self.project.meta.engine.label()
            ))
            .clicked()
        {
            self.recompile_clicked();
        }
    }

    fn compile_menu(&mut self, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors) {
        let engine = self.project.meta.engine;
        let btn = egui::Button::new(RichText::new("⏷").color(c.on_accent)).fill(c.accent);
        egui::containers::menu::MenuButton::from_button(btn)
            .ui(ui, |ui| {
                if ui
                    .checkbox(&mut sh.settings.auto_compile, "Auto compile")
                    .changed()
                {
                    sh.settings_changed = true;
                }
                if ui
                    .add_enabled(
                        self.current.as_deref().is_some_and(is_tex_source),
                        egui::Button::new("Format document").shortcut_text("Ctrl+Shift+F"),
                    )
                    .on_disabled_hover_text("Open a .tex file to format it")
                    .clicked()
                {
                    self.format_current(sh, true);
                    ui.close();
                }
                if ui.button("Recompile from scratch").clicked() {
                    self.recompile_from_scratch();
                    ui.close();
                }
                if self.compile_rx.is_some() && ui.button("Stop compilation").clicked() {
                    self.compile_stop.stop();
                    ui.close();
                }
                ui.separator();
                ui.label(RichText::new("Engine").small().color(c.dim));
                for e in Engine::ALL {
                    if ui
                        .selectable_label(self.project.meta.engine == e, e.label())
                        .clicked()
                    {
                        if self.project.meta.engine != e {
                            self.project.meta.engine = e;
                            let _ = self.project.save_meta();
                            self.start_compile();
                        }
                        ui.close();
                    }
                }
                ui.separator();
                ui.label(RichText::new("Main document").small().color(c.dim));
                let mut files = Vec::new();
                all_files(&self.tree, &mut files);
                for f in files
                    .iter()
                    .filter(|f| f.extension().is_some_and(|e| e == "tex"))
                {
                    let s = f.to_string_lossy().into_owned();
                    if ui
                        .selectable_label(self.project.meta.main_file == s, &s)
                        .clicked()
                    {
                        self.project.meta.main_file = s;
                        let _ = self.project.save_meta();
                        self.pdf.clear();
                        self.start_compile();
                        ui.close();
                    }
                }
            })
            .0
            .on_hover_text(format!(
                "Auto compile, engine ({}), main document, formatting",
                engine.label()
            ));
    }

    /// The logs, as an icon (as in Overleaf): a badge counts the errors,
    /// or the warnings when there are no errors.
    fn log_button(&mut self, ui: &mut egui::Ui, c: &Colors) {
        let (errs, warns) = self
            .last_result
            .as_ref()
            .map(|r| (r.count(Level::Error), r.count(Level::Warning)))
            .unwrap_or((0, 0));
        let plural = |n: usize, one: &str| {
            if n == 1 {
                format!("1 {one}")
            } else {
                format!("{n} {one}s")
            }
        };
        let tip = match (errs, warns) {
            (0, 0) => "Logs: errors, warnings and the raw log".to_string(),
            (0, w) => format!("Logs: {}", plural(w, "warning")),
            (e, 0) => format!("Logs: {}", plural(e, "error")),
            (e, w) => format!("Logs: {}, {}", plural(e, "error"), plural(w, "warning")),
        };
        let r = ui
            .add(egui::Button::new(RichText::new("🖹").color(c.fg)).selected(self.show_log))
            .on_hover_text(tip);
        if errs > 0 {
            paint_badge(ui, c, r.rect, errs, c.error);
        } else if warns > 0 {
            paint_badge(ui, c, r.rect, warns, c.warning);
        }
        if r.clicked() {
            self.show_log = !self.show_log;
        }
    }

    /// Download PDF, as an icon beside the logs.
    fn download_pdf_button(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        let has_pdf = self.project.pdf_path().exists();
        let r = ui
            .add_enabled(has_pdf, egui::Button::new("⬇"))
            .on_hover_text("Download PDF (into Downloads)")
            .on_disabled_hover_text("Download PDF: there is no PDF yet. Compile first.");
        if r.clicked() {
            self.export_pdf(sh);
        }
    }

    /// The rail on the left edge: a button per panel, with what waits in
    /// each.
    pub(super) fn rail(
        &mut self,
        ui: &mut egui::Ui,
        sh: &mut Shared,
        c: &Colors,
        layout: Layout,
        want_layout: &mut Option<Layout>,
    ) {
        let pdf_only = layout == Layout::PdfOnly;
        let (changes, threads) = self.review_counts();
        let review_keys = if sh.settings.vim_mode {
            ":review"
        } else {
            "Ctrl+J"
        };
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if rail_button(
                ui,
                c,
                "🗀",
                self.tree_open && !pdf_only,
                0,
                c.dim,
                "Files and the file outline",
            )
            .clicked()
            {
                if pdf_only {
                    *want_layout = Some(Layout::Split);
                    self.tree_open = true;
                } else {
                    self.tree_open = !self.tree_open;
                }
            }
            if rail_button(
                ui,
                c,
                "💬",
                self.review_ui.open && !pdf_only,
                changes + threads,
                c.dim,
                &format!(
                    "Review: tracked changes and comments ({review_keys})\n{changes} changes · {threads} open comments"
                ),
            )
            .clicked()
            {
                if pdf_only {
                    *want_layout = Some(Layout::Split);
                    self.review_ui.open = true;
                } else {
                    self.review_ui.open = !self.review_ui.open;
                }
            }
            let unread = self.chat_ui.unread;
            let chat_tip = if unread > 0 {
                format!("Chat: {unread} new (:chat)")
            } else {
                "Chat with the others in a live session (:chat)".to_string()
            };
            if rail_button(ui, c, "💭", self.chat_ui.open, unread, c.accent, &chat_tip).clicked() {
                self.chat_toggle();
            }
            if rail_button(
                ui,
                c,
                "📖",
                self.refs_open,
                0,
                c.dim,
                "References: cite and manage them (Ctrl+Shift+R, :Refs)",
            )
            .clicked()
            {
                if self.refs_open {
                    self.close_refs();
                } else {
                    self.open_refs(sh);
                }
            }
        });
    }
}

/// A square button on the rail, with a count in its corner when `count`
/// is not zero.
fn rail_button(
    ui: &mut egui::Ui,
    c: &Colors,
    icon: &str,
    on: bool,
    count: usize,
    badge: Color32,
    tip: &str,
) -> egui::Response {
    let size = egui::vec2(30.0, 30.0);
    let r = ui
        .add_sized(
            size,
            egui::Button::selectable(on, RichText::new(icon).size(16.0)),
        )
        .on_hover_text(tip);
    if count > 0 {
        paint_badge(ui, c, r.rect, count, badge);
    }
    r
}

/// A count in a coloured pill on the top right corner of `at`.
fn paint_badge(ui: &egui::Ui, c: &Colors, at: egui::Rect, count: usize, color: Color32) {
    let text = if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    };
    let font = egui::FontId::proportional(9.0);
    let galley = ui.painter().layout_no_wrap(text, font, c.on_accent);
    let w = (galley.size().x + 6.0).max(14.0);
    let rect = egui::Rect::from_min_size(
        egui::pos2(at.right() - w + 4.0, at.top() - 3.0),
        egui::vec2(w, 14.0),
    );
    ui.painter().rect_filled(rect, 7.0, color);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, c.on_accent);
}
