//! Building blocks for the Settings window: pages, cards, rows and switches,
//! so every setting looks and lines up the same way.

use eframe::egui::{self, Align, Layout, Response, RichText, Sense, Ui, vec2};

use crate::theme::{Colors, mix};

/// The pages of the Settings window.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SettingsPage {
    #[default]
    Editor,
    Writing,
    Macros,
    Compiling,
    References,
    Projects,
    Collab,
    History,
}

impl SettingsPage {
    pub const ALL: [SettingsPage; 8] = [
        SettingsPage::Editor,
        SettingsPage::Writing,
        SettingsPage::Macros,
        SettingsPage::Compiling,
        SettingsPage::References,
        SettingsPage::Projects,
        SettingsPage::Collab,
        SettingsPage::History,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsPage::Editor => "Editor",
            SettingsPage::Writing => "Spelling & completion",
            SettingsPage::Macros => "Tab macros",
            SettingsPage::Compiling => "Compiling & PDF",
            SettingsPage::References => "References",
            SettingsPage::Projects => "Projects",
            SettingsPage::Collab => "Working with others",
            SettingsPage::History => "History & signing",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            SettingsPage::Editor => "✏",
            SettingsPage::Writing => "📚",
            SettingsPage::Macros => "⚡",
            SettingsPage::Compiling => "▶",
            SettingsPage::References => "📖",
            SettingsPage::Projects => "🗀",
            SettingsPage::Collab => "⇅",
            SettingsPage::History => "🕓",
        }
    }
}

/// An entry in the list of pages: icon and name, left-aligned.
pub fn page_button(ui: &mut Ui, c: &Colors, page: SettingsPage, on: bool) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 32.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if on {
            c.accent
        } else if resp.hovered() {
            mix(c.bg, c.accent, 0.15)
        } else {
            egui::Color32::TRANSPARENT
        };
        p.rect_filled(rect, 4.0, fill);
        let fg = if on { c.on_accent } else { c.fg };
        let font = egui::TextStyle::Button.resolve(ui.style());
        let y = rect.center().y;
        p.text(
            egui::pos2(rect.left() + 12.0, y),
            egui::Align2::LEFT_CENTER,
            page.icon(),
            font.clone(),
            fg,
        );
        p.text(
            egui::pos2(rect.left() + 40.0, y),
            egui::Align2::LEFT_CENTER,
            page.label(),
            font,
            fg,
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Tab, ui.is_enabled(), on, page.label())
    });
    resp
}

/// Width kept for a row's control on the right.
const CONTROL_W: f32 = 230.0;
/// How far a dependent setting is indented under the one it depends on.
const SUB_INDENT: f32 = 22.0;

/// An on/off switch. Returns its response; `changed()` is set when flipped.
pub fn toggle(ui: &mut Ui, c: &Colors, on: &mut bool) -> Response {
    let size = vec2(38.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), *on, ""));
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(resp.id, *on);
        let enabled = ui.is_enabled();
        let r = rect.height() / 2.0;
        let mut fill = mix(c.deep, c.accent, t);
        let mut knob = mix(c.dim, c.on_accent, t);
        let mut border = if resp.hovered() && enabled {
            c.accent
        } else {
            mix(c.border, c.accent, t)
        };
        if !enabled {
            fill = mix(c.panel, fill, 0.4);
            knob = mix(c.panel, knob, 0.4);
            border = mix(c.panel, border, 0.4);
        }
        let p = ui.painter();
        p.rect(
            rect,
            r,
            fill,
            egui::Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let x = egui::lerp((rect.left() + r)..=(rect.right() - r), t);
        p.circle_filled(egui::pos2(x, rect.center().y), r - 4.0, knob);
    }
    if resp.hovered() && ui.is_enabled() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// A titled group of settings drawn as a card.
pub fn section(ui: &mut Ui, c: &Colors, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.add_space(4.0);
    ui.label(
        RichText::new(title.to_uppercase())
            .small()
            .strong()
            .color(c.accent),
    );
    ui.add_space(2.0);
    egui::Frame::new()
        .fill(c.panel)
        .stroke(egui::Stroke::new(1.0, mix(c.panel, c.border, 0.6)))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            add(ui);
        });
    ui.add_space(10.0);
}

/// A thin line between two rows of a card.
pub fn divider(ui: &mut Ui, c: &Colors) {
    ui.add_space(5.0);
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(1.0, mix(c.panel, c.border, 0.45)),
    );
    ui.add_space(5.0);
}

/// The name and description of a setting, in `width`. Returns the name's
/// response (it senses clicks when `clickable`).
fn text_block(
    ui: &mut Ui,
    c: &Colors,
    width: f32,
    title: &str,
    desc: &str,
    clickable: bool,
) -> Response {
    let inner = ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 1.0;
        let enabled = ui.is_enabled();
        let fg = if enabled { c.fg } else { c.faint };
        let mut l = egui::Label::new(RichText::new(title).color(fg)).wrap();
        if clickable {
            l = l.sense(Sense::click());
        }
        let r = ui.add(l);
        if !desc.is_empty() {
            let dc = if enabled { c.dim } else { c.faint };
            ui.add(egui::Label::new(RichText::new(desc).small().color(dc)).wrap());
        }
        r
    });
    inner.inner
}

/// A setting: its name and description on the left, `control` on the right.
/// `sub` indents it under the setting it depends on.
pub fn row(
    ui: &mut Ui,
    c: &Colors,
    sub: bool,
    title: &str,
    desc: &str,
    control: impl FnOnce(&mut Ui),
) {
    row_w(ui, c, sub, title, desc, CONTROL_W, control);
}

/// Like [`row`], keeping `control_w` for a narrower (or wider) control.
pub fn row_w(
    ui: &mut Ui,
    c: &Colors,
    sub: bool,
    title: &str,
    desc: &str,
    control_w: f32,
    control: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        if sub {
            ui.add_space(SUB_INDENT);
        }
        let w = (ui.available_width() - control_w - 12.0).max(120.0);
        text_block(ui, c, w, title, desc, false);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 0.0),
            Layout::right_to_left(Align::Center),
            control,
        );
    });
}

/// An on/off setting; clicking its name flips it too. Returns whether it
/// changed.
pub fn toggle_row(
    ui: &mut Ui,
    c: &Colors,
    sub: bool,
    title: &str,
    desc: &str,
    on: &mut bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        if sub {
            ui.add_space(SUB_INDENT);
        }
        let w = (ui.available_width() - 60.0).max(120.0);
        let name = text_block(ui, c, w, title, desc, true);
        if name.clicked() && ui.is_enabled() {
            *on = !*on;
            changed = true;
        }
        if name.hovered() && ui.is_enabled() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 0.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                changed |= toggle(ui, c, on).changed();
            },
        );
    });
    changed
}

/// A setting whose control needs the full width: name and description,
/// then `control` underneath.
pub fn stacked_row(
    ui: &mut Ui,
    c: &Colors,
    sub: bool,
    title: &str,
    desc: &str,
    control: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        if sub {
            ui.add_space(SUB_INDENT);
        }
        ui.vertical(|ui| {
            let w = ui.available_width();
            text_block(ui, c, w, title, desc, false);
            ui.add_space(4.0);
            control(ui);
        });
    });
}

/// A small note under a setting (`color` for warnings and errors).
pub fn note(ui: &mut Ui, sub: bool, text: &str, color: egui::Color32) {
    ui.horizontal(|ui| {
        if sub {
            ui.add_space(SUB_INDENT);
        }
        ui.add(egui::Label::new(RichText::new(text).small().color(color)).wrap());
    });
}

/// The Working with others page: your name and the relay for live
/// sessions. Returns whether anything changed.
pub fn collab_page(ui: &mut Ui, c: &Colors, s: &mut crate::config::Settings) -> bool {
    use crate::config::RelayChoice;
    let mut changed = false;
    section(ui, c, "You", |ui| {
        let git_name = crate::git::user_name()
            .or_else(|| std::env::var("USER").ok())
            .unwrap_or_default();
        row_w(
            ui,
            c,
            false,
            "Your name",
            "What others see in live sessions.",
            220.0,
            |ui| {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut s.your_name)
                            .hint_text(git_name)
                            .desired_width(210.0),
                    )
                    .changed();
            },
        );
        note(
            ui,
            false,
            "Empty uses your git name. Change files carry your git name, as commits do.",
            c.faint,
        );
    });
    section(ui, c, "Connection", |ui| {
        row_w(
            ui,
            c,
            false,
            "Relay",
            "When two computers cannot reach each other directly, a relay passes the traffic along. \
             It stays end-to-end encrypted: the relay cannot read it.",
            220.0,
            |ui| {
                egui::ComboBox::from_id_salt("relay-choice")
                    .selected_text(s.relay.label())
                    .width(210.0)
                    .show_ui(ui, |ui| {
                        for r in RelayChoice::ALL {
                            changed |= ui.selectable_value(&mut s.relay, r, r.label()).changed();
                        }
                    });
            },
        );
        let text = match s.relay {
            RelayChoice::Public => {
                "Free relays run by iroh's makers, meant for small use, with no uptime promise. \
                 Most connections go straight between the computers and never use them."
            }
            RelayChoice::Own => "An iroh relay server you run, for example on a small VPS.",
            RelayChoice::Off => {
                "Only computers that can reach each other directly can join: the same network, \
                 or a VPN such as Tailscale."
            }
        };
        note(ui, false, text, c.dim);
        if s.relay == RelayChoice::Own {
            divider(ui, c);
            row_w(
                ui,
                c,
                true,
                "Relay address",
                "Invite codes you make name it, so the people you invite use it too.",
                260.0,
                |ui| {
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut s.relay_url)
                                .hint_text("https://relay.example.org")
                                .desired_width(250.0),
                        )
                        .changed();
                },
            );
            let url = s.relay_url.trim();
            if url.is_empty() || url.parse::<iroh::RelayUrl>().is_err() {
                note(
                    ui,
                    true,
                    "Enter the relay's address, starting with https://",
                    c.warning,
                );
            }
        }
    });
    changed
}

/// The Tab macros page: turn them on or off, and edit the list. Returns
/// whether anything changed.
pub fn macros_page(ui: &mut Ui, c: &Colors, s: &mut crate::config::Settings) -> bool {
    use crate::editor::snippet::{self, TabMacro};
    let mut changed = false;
    section(ui, c, "Tab macros", |ui| {
        changed |= toggle_row(
            ui,
            c,
            false,
            "Tab expands macros",
            "In insert mode, type a trigger and press Tab: fra becomes \\frac{}{} with the \
             cursor in the numerator. Tab then moves to the next place and Shift+Tab back.",
            &mut s.tab_macros,
        );
    });

    let add_id = egui::Id::unique("macro-trigger-new");
    let mut focus_new = false;
    ui.add_enabled_ui(s.tab_macros, |ui| {
        section(ui, c, "Your macros", |ui| {
            let mono = egui::TextStyle::Monospace;
            let trig_w = 96.0;
            ui.horizontal(|ui| {
                ui.add_sized(
                    [trig_w, 14.0],
                    egui::Label::new(RichText::new("Trigger").small().color(c.dim)),
                );
                ui.add_space(6.0);
                ui.label(RichText::new("Becomes").small().color(c.dim));
            });
            ui.add_space(2.0);
            let mut remove = None;
            let n = s.macros.len();
            for i in 0..n {
                // A trigger used by an earlier macro never expands.
                let dup = s.macros[..i]
                    .iter()
                    .any(|m| !m.trigger.is_empty() && m.trigger == s.macros[i].trigger);
                let m = &mut s.macros[i];
                ui.horizontal_top(|ui| {
                    let mut te = egui::TextEdit::singleline(&mut m.trigger)
                        .id_salt(("macro-trigger", i))
                        .font(mono.clone())
                        .hint_text("trigger")
                        .desired_width(trig_w - 8.0);
                    if i + 1 == n {
                        te = te.id(add_id);
                    }
                    changed |= ui.add(te).changed();
                    ui.add_space(6.0);
                    let rows = m.expansion.lines().count().clamp(1, 12);
                    let w = ui.available_width() - 40.0;
                    // Lines are shown as written, not wrapped: a long one
                    // scrolls sideways.
                    let font = mono.resolve(ui.style());
                    let color = if ui.is_enabled() { c.fg } else { c.faint };
                    let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
                        ui.painter().layout_job(egui::text::LayoutJob::simple(
                            text.as_str().to_owned(),
                            font.clone(),
                            color,
                            f32::INFINITY,
                        ))
                    };
                    ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(w);
                        egui::ScrollArea::horizontal()
                            .id_salt(("macro-expansion-scroll", i))
                            .max_width(w)
                            .show(ui, |ui| {
                                changed |= ui
                                    .add(
                                        egui::TextEdit::multiline(&mut m.expansion)
                                            .id_salt(("macro-expansion", i))
                                            .layouter(&mut layouter)
                                            // Tab types a tab: one indent step.
                                            .lock_focus(true)
                                            .hint_text("\\frac{$1}{$2}")
                                            .desired_rows(rows)
                                            .desired_width(w),
                                    )
                                    .changed();
                            });
                    });
                    if ui
                        .small_button("🗑")
                        .on_hover_text("Delete this macro")
                        .clicked()
                    {
                        remove = Some(i);
                    }
                });
                let problem = snippet::trigger_problem(&m.trigger)
                    .map(str::to_string)
                    .or_else(|| {
                        dup.then(|| {
                            format!("\"{}\" is used above: this one never expands", m.trigger)
                        })
                    });
                if let Some(p) = problem {
                    note(ui, false, &p, c.error);
                }
                ui.add_space(4.0);
            }
            if let Some(i) = remove {
                s.macros.remove(i);
                changed = true;
            }
            if s.macros.is_empty() {
                note(ui, false, "No macros yet.", c.dim);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("✚  Add a macro").clicked() {
                    s.macros.push(TabMacro::new("", ""));
                    changed = true;
                    focus_new = true;
                }
                let missing: Vec<TabMacro> = snippet::defaults()
                    .into_iter()
                    .filter(|d| !s.macros.iter().any(|m| m.trigger == d.trigger))
                    .collect();
                if !missing.is_empty()
                    && ui
                        .button(format!(
                            "↺  Add the {} missing default{}",
                            missing.len(),
                            if missing.len() == 1 { "" } else { "s" }
                        ))
                        .on_hover_text(
                            missing
                                .iter()
                                .map(|m| {
                                    format!(
                                        "{}  →  {}",
                                        m.trigger,
                                        m.expansion.replace('\n', " ⏎ ")
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                        .clicked()
                {
                    s.macros.extend(missing);
                    changed = true;
                }
            });
        });
    });
    if focus_new {
        ui.ctx().memory_mut(|m| m.request_focus(add_id));
    }

    section(ui, c, "Writing an expansion", |ui| {
        let lines: [(&str, &str); 6] = [
            ("$1, $2 ... $9", "Places, visited in this order by Tab."),
            ("$0", "Where the cursor ends up. Without it, the end."),
            (
                "${1:n}",
                "A place holding n. Typing replaces it; Tab keeps it.",
            ),
            (
                "$$1$",
                "A $ not followed by a digit stays a $: this is $·$.",
            ),
            (
                "new line",
                "The next line keeps the indentation of the trigger's line.",
            ),
            ("tab", "One indent step, as set on the Editor page."),
        ];
        for (code, what) in lines {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [110.0, 16.0],
                    egui::Label::new(RichText::new(code).monospace().color(c.accent)),
                );
                ui.add(egui::Label::new(RichText::new(what).small().color(c.dim)).wrap());
            });
        }
        ui.add_space(4.0);
        note(
            ui,
            false,
            "A trigger that starts with a letter only expands at the start of a word, so \
             \\sum and summary leave sum alone. Macros inside macros work too.",
            c.dim,
        );
    });
    changed
}

// ------------------------------------------------------------ the Vim question

/// "How do you quit Vim?": asked before Vim key bindings go on, so that
/// nobody ends up stuck in Normal mode.
#[derive(Default)]
pub struct VimQuiz {
    picked: Option<usize>,
    /// The last answer was wrong.
    wrong: bool,
}

/// The answers, and which one is right.
pub const VIM_QUIZ: [&str; 4] = [
    "Ctrl+C",
    "Esc, then type :q and press Enter",
    "Close the window and hope for the best",
    "You don't. You live there now.",
];
pub const VIM_QUIZ_ANSWER: usize = 1;

/// Draw the question. `Some(true)`: answered right, turn Vim on;
/// `Some(false)`: cancelled.
pub fn vim_quiz(ctx: &egui::Context, c: &Colors, quiz: &mut VimQuiz) -> Option<bool> {
    let mut out = None;
    let resp = egui::Modal::new(egui::Id::unique("vim-quiz")).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.label(
            RichText::new("Before Vim key bindings go on…")
                .heading()
                .color(c.bright),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "With Vim keys, letters are commands until you press i to type, and \
                 the project list and PDF answer to j, k, gg and G. People get stuck. \
                 So, one question first:",
            )
            .color(c.dim),
        );
        ui.add_space(8.0);
        ui.label(RichText::new("How do you quit Vim?").strong().color(c.fg));
        ui.add_space(4.0);
        for (i, a) in VIM_QUIZ.iter().enumerate() {
            if ui.radio(quiz.picked == Some(i), *a).clicked() {
                quiz.picked = Some(i);
                quiz.wrong = false;
            }
        }
        if quiz.wrong {
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Not quite. Esc goes back to Normal mode, then :q and Enter quits \
                     (:wq saves first). Vim stays off for now: try again.",
                )
                .color(c.error),
            );
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let ok = egui::Button::new(RichText::new("Turn on Vim").color(c.on_accent).strong())
                .fill(c.accent);
            if ui.add_enabled(quiz.picked.is_some(), ok).clicked() {
                if quiz.picked == Some(VIM_QUIZ_ANSWER) {
                    out = Some(true);
                } else {
                    quiz.wrong = true;
                    quiz.picked = None;
                }
            }
            if ui.button("Cancel").clicked() {
                out = Some(false);
            }
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new("You can turn them off again here, in Settings → Editor.")
                .small()
                .color(c.faint),
        );
    });
    if out.is_none() && resp.should_close() {
        out = Some(false);
    }
    out
}
