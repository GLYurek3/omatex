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
    Compiling,
    References,
    Projects,
    History,
}

impl SettingsPage {
    pub const ALL: [SettingsPage; 6] = [
        SettingsPage::Editor,
        SettingsPage::Writing,
        SettingsPage::Compiling,
        SettingsPage::References,
        SettingsPage::Projects,
        SettingsPage::History,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsPage::Editor => "Editor",
            SettingsPage::Writing => "Spelling & completion",
            SettingsPage::Compiling => "Compiling & PDF",
            SettingsPage::References => "References",
            SettingsPage::Projects => "Projects",
            SettingsPage::History => "History & signing",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            SettingsPage::Editor => "✏",
            SettingsPage::Writing => "📚",
            SettingsPage::Compiling => "▶",
            SettingsPage::References => "📖",
            SettingsPage::Projects => "🗀",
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
