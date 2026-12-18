//! The egui side of the editor: painting the buffer and feeding input to Vim.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CursorIcon, FontId, Galley, Id, Pos2, Rect, Sense, Stroke, text::LayoutJob,
    text::TextFormat,
};

use super::buffer::{Buffer, Pos, wrap_starts};
use super::highlight::{LineState, Tok, line_spans};
use super::vim::{Effect, Key, Mode, ScrollTo, Vim};
use crate::theme::Colors;

struct WrapCache {
    version: u64,
    cols: usize,
    wrap: bool,
    /// Start column of every display row, per line.
    starts: Vec<Vec<usize>>,
    /// `row_prefix[l]` = index of the first display row of line `l`;
    /// the last element is the total row count.
    row_prefix: Vec<usize>,
    /// The longest line, in characters.
    widest: usize,
}

struct HlCache {
    version: u64,
    states: Vec<LineState>,
}

pub struct EditorView {
    id: Id,
    wrap: Option<WrapCache>,
    hl: Option<HlCache>,
    scroll_y: f32,
    /// How far the text is scrolled sideways; only when lines don't wrap.
    scroll_x: f32,
    last_cursor: Pos,
    last_version: u64,
    pending_scroll_to: Option<ScrollTo>,
    request_focus: bool,
    dragging_scrollbar: bool,
    /// The horizontal scrollbar is being dragged.
    dragging_hbar: bool,
    /// When the text last got a click. A double-click is the text's only
    /// if it got the first click too: one on the project's name opens it,
    /// and the second click of a double-click then lands here.
    last_click: Option<f64>,
    /// Rows per screen, as of the last frame.
    pub view_rows: usize,
    /// Compile diagnostics by line: (is_error, message).
    pub marks: std::collections::BTreeMap<usize, (bool, String)>,
    /// First visible item of the completion menu.
    menu_top: usize,
    /// Where the completion menu was drawn last frame.
    menu_rect: Option<Rect>,
    /// The mouse button went down on the completion menu: until it is
    /// released, the text underneath must not react (no click, no drag).
    menu_press: bool,
    /// Wheel movement over the menu not yet turned into a step.
    menu_scroll: f32,
    /// The menu item the primary button went down on.
    menu_press_item: Option<usize>,
    /// The current mouse press is ignored until all buttons are released:
    /// typing happened during it, or the window lost focus (the release may
    /// never arrive).
    mouse_held_off: bool,
    /// `mouse_held_off` as of this frame, for the completion menu.
    mouse_blocked: bool,
    /// Row height as of the last frame.
    row_h: f32,
    /// Others' cursors (live session), drawn with the text.
    pub remote: Vec<RemoteCaret>,
    /// Tracked changes and comments, drawn with the text.
    pub review: Vec<ReviewMark>,
    /// The top of the text area, as of the last frame.
    top: f32,
}

/// What a review mark shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewKind {
    /// Tracked inserted text: tinted and underlined in its author's colour.
    Insert,
    /// Tracked deleted text: a marker where it was, the text on hover.
    Delete,
    /// Commented text: highlighted.
    Comment,
}

/// A tracked change or comment, drawn with the text.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewMark {
    pub start: Pos,
    /// End (exclusive); the same as `start` for a deletion.
    pub end: Pos,
    pub kind: ReviewKind,
    pub color: Color32,
    /// The cursor is in it (its entry in the review panel is open).
    pub focused: bool,
    /// Shown on hover (deletions: the deleted text).
    pub tip: String,
}

/// Someone else's cursor in a live session.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteCaret {
    pub pos: Pos,
    /// Their selection (end exclusive).
    pub sel: Option<(Pos, Pos)>,
    pub color: Color32,
    pub name: String,
}

pub struct EditorOutput {
    pub effects: Vec<Effect>,
    pub edited: bool,
    pub focused: bool,
    /// The text was double-clicked (its word is selected): the place to
    /// show in the PDF.
    pub double_clicked: bool,
}

impl EditorView {
    pub fn new(id: Id) -> Self {
        Self {
            id,
            wrap: None,
            hl: None,
            scroll_y: 0.0,
            scroll_x: 0.0,
            last_cursor: Pos::default(),
            last_version: 0,
            pending_scroll_to: None,
            request_focus: true,
            dragging_scrollbar: false,
            dragging_hbar: false,
            last_click: None,
            view_rows: 40,
            marks: Default::default(),
            menu_top: 0,
            menu_rect: None,
            menu_press: false,
            menu_scroll: 0.0,
            menu_press_item: None,
            mouse_held_off: false,
            mouse_blocked: false,
            row_h: 0.0,
            remote: Vec::new(),
            review: Vec::new(),
            top: 0.0,
        }
    }

    /// Where the row holding `p` starts on screen (its top), as of the last
    /// frame drawn; None before the first.
    pub fn screen_y(&self, p: Pos) -> Option<f32> {
        self.wrap.as_ref()?;
        Some(self.top + self.row_of(p) as f32 * self.row_h - self.scroll_y)
    }

    #[cfg(test)]
    fn row_h_for_tests(&self) -> f32 {
        self.row_h
    }

    pub fn focus(&mut self) {
        self.request_focus = true;
    }

    /// Reset scroll for a newly opened buffer, centering the cursor.
    pub fn reset(&mut self) {
        self.scroll_y = 0.0;
        self.scroll_x = 0.0;
        self.wrap = None;
        self.hl = None;
        self.pending_scroll_to = Some(ScrollTo::Center);
        self.last_version = 0;
    }

    pub fn center_cursor(&mut self) {
        self.pending_scroll_to = Some(ScrollTo::Center);
    }

    /// The plain editor's keys (Vim bindings off): Shift selects, Ctrl
    /// moves by words and runs the usual shortcuts.
    fn translate_plain(events: &[egui::Event]) -> Vec<Key> {
        use super::vim::{Move, Plain};
        let mut keys = Vec::new();
        for ev in events {
            match ev {
                egui::Event::Text(t) | egui::Event::Ime(egui::ImeEvent::Commit(t)) => {
                    keys.extend(t.chars().filter(|c| !c.is_control()).map(Key::Char))
                }
                egui::Event::Paste(t) => keys.push(Key::Paste(t.clone())),
                egui::Event::Copy => keys.push(Key::Plain(Plain::Copy)),
                egui::Event::Cut => keys.push(Key::Plain(Plain::Cut)),
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    use egui::Key as K;
                    let ctrl = modifiers.ctrl && !modifiers.alt;
                    let select = modifiers.shift;
                    let mv = |to: Move| Some(Key::Plain(Plain::Move { to, select }));
                    let k = match key {
                        K::ArrowLeft if ctrl => mv(Move::WordLeft),
                        K::ArrowRight if ctrl => mv(Move::WordRight),
                        K::Home if ctrl => mv(Move::DocStart),
                        K::End if ctrl => mv(Move::DocEnd),
                        K::Backspace if ctrl => Some(Key::Plain(Plain::DeleteWordBack)),
                        K::Delete if ctrl => Some(Key::Plain(Plain::DeleteWordFwd)),
                        K::OpenBracket if ctrl => Some(Key::Esc),
                        K::A if ctrl => Some(Key::Plain(Plain::SelectAll)),
                        K::Z if ctrl && modifiers.shift => Some(Key::Plain(Plain::Redo)),
                        K::Z if ctrl => Some(Key::Plain(Plain::Undo)),
                        K::Y if ctrl => Some(Key::Plain(Plain::Redo)),
                        K::F if ctrl => Some(Key::Plain(Plain::Find)),
                        K::V if ctrl => read_clipboard().filter(|t| !t.is_empty()).map(Key::Paste),
                        _ if ctrl => {
                            let name = key.name();
                            name.chars()
                                .next()
                                .filter(|_| {
                                    name.len() == 1 && name.chars().all(|c| c.is_ascii_alphabetic())
                                })
                                .map(|c| Key::Ctrl(c.to_ascii_lowercase()))
                        }
                        K::F3 => Some(Key::Plain(Plain::FindNext(!modifiers.shift))),
                        K::ArrowLeft if select => mv(Move::Left),
                        K::ArrowRight if select => mv(Move::Right),
                        K::ArrowUp if select => mv(Move::Up),
                        K::ArrowDown if select => mv(Move::Down),
                        K::Home if select => mv(Move::LineStart),
                        K::End if select => mv(Move::LineEnd),
                        K::PageUp if select => mv(Move::PageUp),
                        K::PageDown if select => mv(Move::PageDown),
                        K::Escape => Some(Key::Esc),
                        K::Enter => Some(Key::Enter),
                        K::Backspace => Some(Key::Backspace),
                        K::Tab if modifiers.shift => Some(Key::BackTab),
                        K::Tab => Some(Key::Tab),
                        K::Delete => Some(Key::Delete),
                        K::ArrowLeft => Some(Key::Left),
                        K::ArrowRight => Some(Key::Right),
                        K::ArrowUp => Some(Key::Up),
                        K::ArrowDown => Some(Key::Down),
                        K::Home => Some(Key::Home),
                        K::End => Some(Key::End),
                        K::PageUp => Some(Key::PageUp),
                        K::PageDown => Some(Key::PageDown),
                        _ => None,
                    };
                    keys.extend(k);
                }
                _ => {}
            }
        }
        keys
    }

    fn translate(events: &[egui::Event], mode: Mode) -> Vec<Key> {
        let mut keys = Vec::new();
        for ev in events {
            match ev {
                egui::Event::Text(t) => {
                    keys.extend(t.chars().filter(|c| !c.is_control()).map(Key::Char))
                }
                egui::Event::Ime(egui::ImeEvent::Commit(t)) => {
                    keys.extend(t.chars().filter(|c| !c.is_control()).map(Key::Char))
                }
                egui::Event::Paste(t) => keys.push(Key::Paste(t.clone())),
                egui::Event::Copy => {
                    // Ctrl+C: leaves insert/command mode like in Vim; in visual
                    // mode copy the selection to the system clipboard.
                    match mode {
                        Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                            keys.extend([Key::Char('"'), Key::Char('+'), Key::Char('y')]);
                        }
                        _ => keys.push(Key::Ctrl('c')),
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    use egui::Key as K;
                    if modifiers.ctrl && !modifiers.alt {
                        let name = key.name();
                        if let Some(ch) = name.chars().next().filter(|_| {
                            name.len() == 1 && name.chars().all(|c| c.is_ascii_alphabetic())
                        }) {
                            let typing =
                                matches!(mode, Mode::Insert | Mode::Replace | Mode::Command);
                            if ch.eq_ignore_ascii_case(&'v') && (modifiers.shift || typing) {
                                // Ctrl+Shift+V, and Ctrl+V while typing: paste
                                // from the clipboard. Otherwise Ctrl+V is
                                // Vim's block selection.
                                if let Some(t) = read_clipboard().filter(|t| !t.is_empty()) {
                                    keys.push(Key::Paste(t));
                                }
                                continue;
                            }
                            keys.push(Key::Ctrl(ch.to_ascii_lowercase()));
                            continue;
                        }
                        if *key == K::OpenBracket {
                            keys.push(Key::Esc);
                        }
                        continue;
                    }
                    let k = match key {
                        K::Escape => Some(Key::Esc),
                        K::Enter => Some(Key::Enter),
                        K::Backspace => Some(Key::Backspace),
                        K::Tab if modifiers.shift => Some(Key::BackTab),
                        K::Tab => Some(Key::Tab),
                        K::Delete => Some(Key::Delete),
                        K::ArrowLeft => Some(Key::Left),
                        K::ArrowRight => Some(Key::Right),
                        K::ArrowUp => Some(Key::Up),
                        K::ArrowDown => Some(Key::Down),
                        K::Home => Some(Key::Home),
                        K::End => Some(Key::End),
                        K::PageUp => Some(Key::PageUp),
                        K::PageDown => Some(Key::PageDown),
                        _ => None,
                    };
                    if let Some(k) = k {
                        keys.push(k);
                    }
                }
                _ => {}
            }
        }
        keys
    }

    fn ensure_wrap(&mut self, buf: &Buffer, cols: usize, wrap: bool) {
        let ok = self
            .wrap
            .as_ref()
            .is_some_and(|w| w.version == buf.version() && w.cols == cols && w.wrap == wrap);
        if ok {
            return;
        }
        let mut starts = Vec::with_capacity(buf.line_count());
        let mut row_prefix = Vec::with_capacity(buf.line_count() + 1);
        let mut rows = 0;
        let mut widest = 0;
        for l in 0..buf.line_count() {
            row_prefix.push(rows);
            widest = widest.max(buf.line_len(l));
            let s = if wrap {
                wrap_starts(buf.line(l), cols)
            } else {
                vec![0]
            };
            rows += s.len();
            starts.push(s);
        }
        row_prefix.push(rows);
        self.wrap = Some(WrapCache {
            version: buf.version(),
            cols,
            wrap,
            starts,
            row_prefix,
            widest,
        });
    }

    fn ensure_hl(&mut self, buf: &Buffer) {
        if self.hl.as_ref().is_some_and(|h| h.version == buf.version()) {
            return;
        }
        let mut states = Vec::with_capacity(buf.line_count());
        let mut st = LineState::Normal;
        for l in 0..buf.line_count() {
            states.push(st);
            st = line_spans(buf.line(l), st).1;
        }
        self.hl = Some(HlCache {
            version: buf.version(),
            states,
        });
    }

    /// Display row of a buffer position.
    fn row_of(&self, p: Pos) -> usize {
        let w = self.wrap.as_ref().unwrap();
        let l = p.line.min(w.starts.len().saturating_sub(1));
        let seg = w.starts[l].iter().rposition(|s| *s <= p.col).unwrap_or(0);
        w.row_prefix[l] + seg
    }

    /// (line, segment) of a display row.
    fn line_of_row(&self, row: usize) -> (usize, usize) {
        let w = self.wrap.as_ref().unwrap();
        let total = *w.row_prefix.last().unwrap();
        let row = row.min(total.saturating_sub(1));
        let l = match w.row_prefix.binary_search(&row) {
            Ok(i) => {
                // Several entries can be equal only for the trailing total.
                i.min(w.starts.len() - 1)
            }
            Err(i) => i - 1,
        };
        (l, row - w.row_prefix[l])
    }

    fn color_of(c: &Colors, t: Tok) -> Color32 {
        match t {
            Tok::Text => c.fg,
            Tok::Command => c.syn_command,
            Tok::Section => c.syn_section,
            Tok::Env => c.syn_env,
            Tok::Math => c.syn_math,
            Tok::Comment => c.syn_comment,
            Tok::Brace => c.syn_brace,
            Tok::Special => c.syn_special,
        }
    }

    fn row_galley(
        &self,
        ui: &egui::Ui,
        buf: &Buffer,
        line: usize,
        seg: usize,
        font: &FontId,
        c: &Colors,
    ) -> (Arc<Galley>, usize, usize) {
        let w = self.wrap.as_ref().unwrap();
        let starts = &w.starts[line];
        let s = starts[seg];
        let e = starts.get(seg + 1).copied().unwrap_or(buf.line_len(line));
        let chars = buf.line(line);
        let state = self
            .hl
            .as_ref()
            .and_then(|h| h.states.get(line).copied())
            .unwrap_or_default();
        let (spans, _) = line_spans(chars, state);
        let mut job = LayoutJob::default();
        for (a, b, t) in spans {
            let a = a.max(s);
            let b = b.min(e);
            if a >= b {
                continue;
            }
            // Tabs render as one blank cell so columns stay 1:1 with chars.
            let text: String = chars[a..b]
                .iter()
                .map(|ch| if *ch == '\t' { ' ' } else { *ch })
                .collect();
            let italic = t == Tok::Comment;
            job.append(
                &text,
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color: Self::color_of(c, t),
                    italics: italic,
                    ..Default::default()
                },
            );
        }
        job.wrap.max_width = f32::INFINITY;
        let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
        (galley, s, e)
    }

    fn x_of(galley: &Galley, idx: usize) -> f32 {
        galley.pos_from_cursor(egui::text::CCursor::new(idx)).min.x
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        buf: &mut Buffer,
        vim: &mut Vim,
        c: &Colors,
        font_size: f32,
        active: bool,
    ) -> EditorOutput {
        let mut out = EditorOutput {
            effects: Vec::new(),
            edited: false,
            focused: false,
            double_clicked: false,
        };
        // Turning Vim on or off changes the mode.
        vim.settle(buf);
        let rect = ui.available_rect_before_wrap();
        self.top = rect.top();
        let resp = ui.interact(rect, self.id, Sense::click_and_drag());
        ui.allocate_rect(rect, Sense::hover());
        // Clicking a toolbar button or the PDF clears focus; when no other
        // widget (a text field) holds it, the keyboard belongs to the editor.
        let nobody = ui.memory(|m| m.focused().is_none());
        // Only real mouse clicks count: egui also reports Space/Enter on a
        // focused widget as a click (`clicked()`), which here would move the
        // cursor to the mouse pointer on every space typed.
        let mouse_clicked = resp.clicked_by(egui::PointerButton::Primary);
        let now = ui.input(|i| i.time);
        let double_delay = ui.ctx().options(|o| o.input_options.max_double_click_delay);
        let double_clicked = resp.double_clicked()
            && self
                .last_click
                .is_some_and(|t| now - t <= double_delay + 0.05);
        if mouse_clicked {
            self.last_click = Some(now);
        }
        if mouse_clicked || resp.drag_started() || (active && (self.request_focus || nobody)) {
            ui.memory_mut(|m| m.request_focus(self.id));
        }
        let focused = ui.memory(|m| m.has_focus(self.id));
        // A widget clicked in the same frame (a file in the tree, a log entry)
        // can take focus back; keep asking until the editor really has it.
        if focused {
            self.request_focus = false;
        } else if self.request_focus && active {
            ui.ctx().request_repaint();
        }
        out.focused = focused;
        if focused {
            ui.ctx()
                .data_mut(|d| d.insert_temp(egui::Id::unique(EDITOR_KEYS), true));
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    self.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }

        let font = FontId::monospace(font_size);
        let (row_h, char_w) = ui
            .ctx()
            .fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, 'M')));
        let row_h = (row_h * 1.2).round();
        self.row_h = row_h;
        let digits = (buf.line_count().max(1) as f32).log10().floor() as usize + 1;
        let show_numbers = vim.opts.number || vim.opts.relative_number;
        let gutter_w = if show_numbers {
            (digits.max(3) as f32 + 2.0) * char_w
        } else {
            char_w
        };
        let pad = char_w * 0.8;
        let scrollbar_w = 8.0;
        let text_x0 = rect.left() + gutter_w + pad;
        let cols = (((rect.width() - gutter_w - pad * 2.0 - scrollbar_w) / char_w).floor()
            as usize)
            .max(10);
        let view_rows = ((rect.height() / row_h).floor() as usize).max(1);
        self.view_rows = view_rows;

        // ---------------- keyboard
        if std::env::var_os("OMATEX_DEBUG_KEYS").is_some() {
            let evs: Vec<_> = ui.input(|i| {
                i.events
                    .iter()
                    .filter(|e| matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)))
                    .cloned()
                    .collect()
            });
            if !evs.is_empty() {
                eprintln!("[keys] focused={focused} {evs:?}");
            }
        }
        if focused {
            let events = ui.input(|i| i.events.clone());
            let keys = if vim.opts.vim {
                Self::translate(&events, vim.mode())
            } else {
                Self::translate_plain(&events)
            };
            if !keys.is_empty() {
                // Typing wins over the mouse: a press still held now (or a
                // release that never arrived) is ignored.
                if ui.input(|i| i.pointer.any_down()) {
                    self.mouse_held_off = true;
                }
                // Give Vim the current viewport before it handles H/M/L, ^D...
                self.ensure_wrap(buf, cols, vim.opts.wrap);
                let top = self.line_of_row((self.scroll_y / row_h).floor() as usize).0;
                vim.set_viewport(top, view_rows, if vim.opts.wrap { cols } else { 0 });
                let mut clip = read_clipboard;
                for k in keys {
                    let effs = vim.handle_key(buf, k, &mut clip);
                    out.effects.extend(effs);
                }
            }
        }

        self.ensure_wrap(buf, cols, vim.opts.wrap);
        self.ensure_hl(buf);
        let total_rows = *self.wrap.as_ref().unwrap().row_prefix.last().unwrap();

        // ---------------- mouse
        let pos_at = |this: &Self, ui: &egui::Ui, buf: &Buffer, p: Pos2| -> Pos {
            let row = ((p.y - rect.top() + this.scroll_y) / row_h)
                .floor()
                .max(0.0) as usize;
            let (line, seg) = this.line_of_row(row);
            let (galley, s, e) = this.row_galley(ui, buf, line, seg, &font, c);
            let idx = galley
                .cursor_from_pos(egui::vec2(p.x - text_x0 + this.scroll_x, row_h * 0.5))
                .index
                .0;
            let col = (s + idx).min(e);
            Pos::new(line, col)
        };
        let scrollbar_rect = Rect::from_min_max(
            egui::pos2(rect.right() - scrollbar_w, rect.top()),
            rect.right_bottom(),
        );
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let on_scrollbar = pointer.is_some_and(|p| scrollbar_rect.contains(p));
        // Unwrapped lines can be wider than the view: they scroll sideways,
        // with a scrollbar along the bottom of the text.
        let nowrap = !vim.opts.wrap;
        if !nowrap {
            self.scroll_x = 0.0;
            self.dragging_hbar = false;
        }
        let text_w = (rect.right() - scrollbar_w - pad - text_x0).max(char_w);
        let content_w = (self.wrap.as_ref().unwrap().widest as f32 + 2.0) * char_w;
        let hbar_shown = nowrap && content_w > text_w;
        let hbar_rect = Rect::from_min_max(
            egui::pos2(rect.left() + gutter_w, rect.bottom() - scrollbar_w),
            egui::pos2(rect.right() - scrollbar_w, rect.bottom()),
        );
        let on_hbar = hbar_shown && pointer.is_some_and(|p| hbar_rect.contains(p));
        // Where a click places the cursor: not on either scrollbar.
        let mut text_rect = text_area(rect, scrollbar_w);
        if hbar_shown {
            text_rect.max.y = hbar_rect.top();
        }
        // The completion menu sits on top of the text. A press that starts on
        // it belongs to the menu, even if the pointer moves a little before
        // the button is released (egui then sees a drag, which would
        // otherwise reach the text below and move the cursor there).
        let on_menu = |p: Option<Pos2>| self.menu_rect.zip(p).is_some_and(|(r, p)| r.contains(p));
        let (any_down, press_origin) =
            ui.input(|i| (i.pointer.any_down(), i.pointer.press_origin()));
        if !any_down {
            self.menu_press = false;
        } else if on_menu(press_origin) {
            self.menu_press = true;
        }
        let pointer_on_menu = on_menu(pointer);
        // A press held while typing, or one whose release was lost when
        // focus went elsewhere, must not leave the cursor following the
        // pointer. A new press starts afresh.
        let (any_pressed, focus_lost) = ui.input(|i| {
            (
                i.pointer.any_pressed(),
                i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::WindowFocused(false))),
            )
        });
        if any_pressed {
            self.mouse_held_off = false;
        }
        if focus_lost {
            self.mouse_held_off = true;
        }
        let blocked = self.mouse_held_off;
        self.mouse_blocked = blocked;
        if !any_down {
            self.mouse_held_off = false;
        }
        if resp.drag_started() && on_scrollbar && !blocked {
            self.dragging_scrollbar = true;
        } else if resp.drag_started() && on_hbar && !blocked {
            self.dragging_hbar = true;
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.dragging_scrollbar = false;
            self.dragging_hbar = false;
        }
        let content_h = total_rows as f32 * row_h;
        let max_scroll = (content_h - rect.height() * 0.5).max(0.0);
        if self.dragging_scrollbar {
            if let Some(p) = pointer {
                let frac = ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
                self.scroll_y = (frac * content_h - rect.height() * 0.5).clamp(0.0, max_scroll);
            }
        } else if self.dragging_hbar {
            if let Some(p) = pointer {
                let frac = ((p.x - hbar_rect.left()) / hbar_rect.width()).clamp(0.0, 1.0);
                self.scroll_x = frac * content_w - text_w * 0.5;
            }
        } else if !self.menu_press
            && !blocked
            && let Some(p) = pointer.filter(|p| text_rect.contains(*p) || resp.dragged())
        {
            if double_clicked {
                let pos = pos_at(self, ui, buf, p);
                vim.select_word_at(buf, pos);
                out.double_clicked = true;
            } else if (mouse_clicked || resp.drag_started())
                && !vim.opts.vim
                && ui.input(|i| i.modifiers.shift)
            {
                // Shift+click extends the plain editor's selection.
                let pos = pos_at(self, ui, buf, p);
                vim.drag(buf, pos);
            } else if mouse_clicked || resp.drag_started() {
                let pos = pos_at(self, ui, buf, p);
                vim.click(buf, pos);
            } else if resp.dragged() {
                let pos = pos_at(self, ui, buf, p);
                vim.drag(buf, pos);
                // Auto-scroll while dragging past the edges.
                if p.y < rect.top() + row_h {
                    self.scroll_y -= row_h * 0.5;
                } else if p.y > rect.bottom() - row_h {
                    self.scroll_y += row_h * 0.5;
                }
            }
        }
        // Right-click on a misspelled word: suggestions.
        if !blocked
            && !self.menu_press
            && resp.secondary_clicked()
            && let Some(p) = pointer.filter(|p| text_rect.contains(*p))
        {
            let pos = pos_at(self, ui, buf, p);
            if vim.open_spell_menu(buf, pos, true) {
                ui.memory_mut(|m| m.request_focus(self.id));
            }
        }
        if pointer_on_menu && vim.completion().is_some() {
            // The wheel over the menu moves through the items.
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            // Turning the wheel the other way starts afresh.
            if dy * self.menu_scroll < 0.0 {
                self.menu_scroll = 0.0;
            }
            self.menu_scroll += dy;
            // About one wheel notch per item.
            let step = 40.0;
            while self.menu_scroll >= step {
                self.menu_scroll -= step;
                vim.completion_step(-1);
            }
            while self.menu_scroll <= -step {
                self.menu_scroll += step;
                vim.completion_step(1);
            }
        } else if resp.hovered() || resp.dragged() {
            self.menu_scroll = 0.0;
            let (dx, dy) = ui.input(|i| (i.smooth_scroll_delta.x, i.smooth_scroll_delta.y));
            if !ui.input(|i| i.modifiers.command) {
                self.scroll_y -= dy;
                // Sideways: a tilting wheel, a touchpad, or Shift+wheel.
                if nowrap {
                    self.scroll_x -= dx;
                }
            }
        }

        // ---------------- effects that touch the view
        let mut passthrough = Vec::new();
        for e in out.effects.drain(..) {
            match e {
                Effect::ScrollLines(n) => self.scroll_y += n as f32 * row_h,
                Effect::ScrollCursor(to) => self.pending_scroll_to = Some(to),
                Effect::Clipboard(text) => write_clipboard(ui.ctx(), text),
                other => passthrough.push(other),
            }
        }
        out.effects = passthrough;

        // ---------------- keep the cursor visible
        let cursor_row = self.row_of(vim.cursor);
        let cur_y = cursor_row as f32 * row_h;
        let follow = self.pending_scroll_to.is_some()
            || vim.cursor != self.last_cursor
            || buf.version() != self.last_version;
        if let Some(to) = self.pending_scroll_to.take() {
            self.scroll_y = match to {
                ScrollTo::Top => cur_y,
                ScrollTo::Center => cur_y - rect.height() * 0.5 + row_h * 0.5,
                ScrollTo::Bottom => cur_y - rect.height() + row_h,
            };
        } else if vim.cursor != self.last_cursor || buf.version() != self.last_version {
            let margin = (3.0 * row_h).min(rect.height() * 0.25);
            if cur_y < self.scroll_y + margin {
                self.scroll_y = cur_y - margin;
            } else if cur_y + row_h > self.scroll_y + rect.height() - margin {
                self.scroll_y = cur_y + row_h - rect.height() + margin;
            }
        }
        out.edited = buf.version() != self.last_version && self.last_version != 0;
        self.last_cursor = vim.cursor;
        self.last_version = buf.version();
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll.max(0.0));
        if nowrap {
            // The cursor's place on its line (a line is one row here).
            let cur = vim.cursor;
            let (g, s, e) = self.row_galley(ui, buf, cur.line, 0, &font, c);
            let cur_x = Self::x_of(&g, cur.col.saturating_sub(s).min(e - s));
            let margin = (4.0 * char_w).min(text_w * 0.25);
            if follow {
                if cur_x < self.scroll_x + margin {
                    self.scroll_x = cur_x - margin;
                } else if cur_x + char_w > self.scroll_x + text_w - margin {
                    self.scroll_x = cur_x + char_w - text_w + margin;
                }
            }
            // Wide characters can make a line longer than its length says:
            // the cursor can always be reached.
            let max_x = (content_w - text_w).max(cur_x + char_w + margin - text_w);
            self.scroll_x = self.scroll_x.clamp(0.0, max_x.max(0.0));
        }
        let first_row = (self.scroll_y / row_h).floor() as usize;
        let top_line = self.line_of_row(first_row).0;
        vim.set_viewport(top_line, view_rows, if vim.opts.wrap { cols } else { 0 });

        // ---------------- paint
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, c.bg);
        let gutter =
            Rect::from_min_max(rect.min, egui::pos2(rect.left() + gutter_w, rect.bottom()));
        painter.rect_filled(gutter, 0.0, c.panel);
        // The text, scrolled sideways: it slides under the line numbers, and
        // so does everything drawn with it (cursors, selections, marks).
        let tx = text_x0 - self.scroll_x;
        let tp = painter.with_clip_rect(
            Rect::from_min_max(egui::pos2(gutter.right(), rect.top()), rect.right_bottom())
                .intersect(painter.clip_rect()),
        );
        // Where typing breaks lines (`textwidth`).
        let tw = vim.opts.textwidth;
        if tw > 0 {
            let x = tx + tw as f32 * char_w;
            if x > gutter.right() && x < rect.right() - scrollbar_w {
                painter.vline(
                    x.round() + 0.5,
                    rect.y_range(),
                    egui::Stroke::new(1.0, c.faint.gamma_multiply(0.35)),
                );
            }
        }

        // A macro place's default text shows as selected: typing replaces it.
        // So does the plain editor's selection (`[start, end)`).
        let sel = vim.selection().or_else(|| {
            vim.plain_selection()
                .or_else(|| vim.snippet_default())
                .map(|(s, e)| super::vim::Selection {
                    start: s,
                    end: if e.col > 0 {
                        Pos::new(e.line, e.col - 1)
                    } else {
                        Pos::new(e.line - 1, buf.line_len(e.line - 1))
                    },
                    linewise: false,
                    block: None,
                })
        });
        let mode = vim.mode();
        let search_re = vim.highlight_regex();
        let last_row = (first_row + view_rows + 2).min(total_rows);
        let cursor_line = vim.cursor.line;
        // Where the cursor was drawn (left edge, row top), for the menu.
        let mut cursor_xy: Option<(f32, f32)> = None;
        // Others' name tags, drawn over the text at the end.
        let mut remote_tags: Vec<(egui::Pos2, Color32, String)> = Vec::new();
        // Misspelled words per visible line, and where the spelling menu's
        // word starts on screen.
        let mut spell_lines: std::collections::HashMap<usize, Vec<(usize, usize, String)>> =
            Default::default();
        let spell_on = vim.speller().is_some();
        let spell_menu_at = vim.spell_menu().map(|m| (m.line, m.start));
        let mut spell_anchor: Option<(f32, f32)> = None;
        let mut row = first_row;
        while row < last_row {
            let (line, seg) = self.line_of_row(row);
            let y = rect.top() + row as f32 * row_h - self.scroll_y;
            let row_rect =
                Rect::from_min_size(egui::pos2(rect.left(), y), egui::vec2(rect.width(), row_h));
            if line == cursor_line && sel.is_none() {
                painter.rect_filled(
                    Rect::from_min_max(
                        egui::pos2(gutter.right(), y),
                        egui::pos2(rect.right(), y + row_h),
                    ),
                    0.0,
                    c.raised,
                );
            }
            // Diagnostic marker: a coloured bar at the gutter edge, message on hover.
            if seg == 0
                && let Some((is_err, msg)) = self.marks.get(&line)
            {
                let col = if *is_err { c.error } else { c.warning };
                let bar = Rect::from_min_size(
                    egui::pos2(gutter.left(), y + 1.0),
                    egui::vec2(3.0, row_h - 2.0),
                );
                painter.rect_filled(bar, 0.0, col);
                painter.rect_filled(
                    Rect::from_min_max(
                        egui::pos2(gutter.right(), y),
                        egui::pos2(rect.right(), y + row_h),
                    ),
                    0.0,
                    col.gamma_multiply(0.10),
                );
                let hit = Rect::from_min_max(
                    egui::pos2(gutter.left(), y),
                    egui::pos2(gutter.right(), y + row_h),
                );
                if ui.rect_contains_pointer(hit) {
                    egui::Tooltip::always_open(
                        ui.ctx().clone(),
                        ui.layer_id(),
                        self.id.with("mark"),
                        egui::PopupAnchor::Pointer,
                    )
                    .show(|ui| {
                        ui.label(egui::RichText::new(msg).color(col));
                    });
                }
            }
            // Line numbers (only on the first row of a line).
            if seg == 0 && show_numbers {
                let (num, color) = if vim.opts.relative_number && line != cursor_line {
                    (
                        (line as i64 - cursor_line as i64)
                            .unsigned_abs()
                            .to_string(),
                        c.faint,
                    )
                } else {
                    (
                        (line + 1).to_string(),
                        if line == cursor_line {
                            c.accent
                        } else {
                            c.faint
                        },
                    )
                };
                painter.text(
                    egui::pos2(gutter.right() - char_w, y + row_h * 0.5),
                    egui::Align2::RIGHT_CENTER,
                    num,
                    FontId::monospace(font_size * 0.9),
                    color,
                );
            } else if seg > 0 && show_numbers {
                painter.text(
                    egui::pos2(gutter.right() - char_w, y + row_h * 0.5),
                    egui::Align2::RIGHT_CENTER,
                    "↪",
                    FontId::monospace(font_size * 0.7),
                    c.faint.gamma_multiply(0.6),
                );
            }

            let (galley, s, e) = self.row_galley(ui, buf, line, seg, &font, c);
            let gy = y + (row_h - galley.size().y.max(1.0)) * 0.5;
            let is_last_seg = e == buf.line_len(line);

            // Tracked insertions and comments: a tint under the text.
            let span = |m: &ReviewMark| -> Option<(f32, f32)> {
                if line < m.start.line || line > m.end.line {
                    return None;
                }
                let a = if line == m.start.line {
                    m.start.col.max(s)
                } else {
                    s
                };
                let b = if line == m.end.line {
                    m.end.col.min(e)
                } else {
                    e + usize::from(is_last_seg)
                };
                if a >= b {
                    return None;
                }
                let x0 = tx + Self::x_of(&galley, a.saturating_sub(s).min(e - s));
                let x_end = tx + Self::x_of(&galley, b.saturating_sub(s).min(e - s));
                Some((x0, if b > e { x_end + char_w * 0.5 } else { x_end }))
            };
            for m in &self.review {
                if m.kind == ReviewKind::Delete {
                    continue;
                }
                let Some((x0, x1)) = span(m) else { continue };
                let (color, a) = match (m.kind, m.focused) {
                    (ReviewKind::Comment, f) => (c.warning, if f { 0.38 } else { 0.18 }),
                    (_, f) => (m.color, if f { 0.34 } else { 0.16 }),
                };
                tp.rect_filled(
                    Rect::from_min_max(egui::pos2(x0, y), egui::pos2(x1.max(x0 + 2.0), y + row_h)),
                    0.0,
                    color.gamma_multiply(a),
                );
            }

            // Search matches
            if let Some(re) = &search_re {
                let text = buf.line_string(line);
                for m in re.find_iter(&text) {
                    let a = text[..m.start()].chars().count();
                    let b = text[..m.end()].chars().count().max(a + 1);
                    let (a2, b2) = (a.max(s), b.min(e));
                    if a2 < b2 || (a2 == b2 && a == b && a >= s && a < e.max(s + 1)) {
                        let x0 = tx + Self::x_of(&galley, a2 - s);
                        let x1 =
                            (tx + Self::x_of(&galley, (b2 - s).min(e - s))).max(x0 + char_w * 0.5);
                        tp.rect_filled(
                            Rect::from_min_max(
                                egui::pos2(x0, y + 1.0),
                                egui::pos2(x1, y + row_h - 1.0),
                            ),
                            2.0,
                            c.syn_special.gamma_multiply(0.35),
                        );
                    }
                }
            }

            // Visual selection
            if let Some(sel) = sel
                && line >= sel.start.line
                && line <= sel.end.line
            {
                let (a, b) = if let Some((left, right)) = sel.block {
                    // Block: the same columns on every line, only where
                    // the line has text.
                    (left.max(s), right.saturating_add(1).min(e))
                } else if sel.linewise {
                    (s, e + usize::from(is_last_seg))
                } else {
                    let a = if line == sel.start.line {
                        sel.start.col.max(s)
                    } else {
                        s
                    };
                    let b = if line == sel.end.line {
                        (sel.end.col + 1).min(e + usize::from(is_last_seg))
                    } else {
                        e + usize::from(is_last_seg)
                    };
                    (a, b)
                };
                let empty_line = a == b && a == s && buf.line_len(line) == 0;
                if a < b || (empty_line && sel.block.is_none()) {
                    let x0 = tx + Self::x_of(&galley, a.saturating_sub(s).min(e - s));
                    let x_end = tx + Self::x_of(&galley, b.saturating_sub(s).min(e - s));
                    // Past-the-end selects the line break: show one cell.
                    let x1 = if b > e { x_end + char_w } else { x_end };
                    tp.rect_filled(
                        Rect::from_min_max(
                            egui::pos2(x0, y),
                            egui::pos2(x1.max(x0 + 2.0), y + row_h),
                        ),
                        0.0,
                        c.selection,
                    );
                }
            }

            // Others' selections (live session).
            for rc in &self.remote {
                let Some((ss, se)) = rc.sel else { continue };
                if line < ss.line || line > se.line {
                    continue;
                }
                let a = if line == ss.line { ss.col.max(s) } else { s };
                let b = if line == se.line {
                    se.col.min(e)
                } else {
                    e + usize::from(is_last_seg)
                };
                if a >= b {
                    continue;
                }
                let x0 = tx + Self::x_of(&galley, a.saturating_sub(s).min(e - s));
                let x_end = tx + Self::x_of(&galley, b.saturating_sub(s).min(e - s));
                let x1 = if b > e { x_end + char_w } else { x_end };
                tp.rect_filled(
                    Rect::from_min_max(egui::pos2(x0, y), egui::pos2(x1.max(x0 + 2.0), y + row_h)),
                    0.0,
                    rc.color.gamma_multiply(0.25),
                );
            }

            tp.galley(egui::pos2(tx, gy), galley.clone(), c.fg);

            // Tracked insertions are underlined; deletions get a marker
            // where the text was, and show it on hover.
            for m in &self.review {
                match m.kind {
                    ReviewKind::Insert => {
                        if let Some((x0, x1)) = span(m) {
                            tp.line_segment(
                                [
                                    egui::pos2(x0, y + row_h - 1.5),
                                    egui::pos2(x1, y + row_h - 1.5),
                                ],
                                Stroke::new(if m.focused { 2.0 } else { 1.2 }, m.color),
                            );
                        }
                    }
                    ReviewKind::Delete => {
                        let p = m.start;
                        let here = p.line == line
                            && p.col >= s
                            && (p.col < e || (is_last_seg && p.col >= e));
                        if !here {
                            continue;
                        }
                        let x = tx + Self::x_of(&galley, (p.col - s).min(e - s));
                        let w = if m.focused { 2.5 } else { 1.5 };
                        tp.rect_filled(
                            Rect::from_min_size(
                                egui::pos2(x - w * 0.5, y + 1.0),
                                egui::vec2(w, row_h - 2.0),
                            ),
                            0.0,
                            m.color,
                        );
                        // A flag on top, so it does not look like the
                        // mouse's I-beam.
                        let t = (row_h * 0.26).clamp(3.5, 7.0);
                        tp.add(egui::Shape::convex_polygon(
                            vec![
                                egui::pos2(x - t, y + 1.0),
                                egui::pos2(x + t, y + 1.0),
                                egui::pos2(x, y + 1.0 + t * 1.2),
                            ],
                            m.color,
                            Stroke::NONE,
                        ));
                        let hit = Rect::from_min_max(
                            egui::pos2(x - t - 1.0, y),
                            egui::pos2(x + t + 1.0, y + row_h),
                        );
                        if !m.tip.is_empty()
                            && ui.rect_contains_pointer(hit.intersect(tp.clip_rect()))
                        {
                            egui::Tooltip::always_open(
                                ui.ctx().clone(),
                                ui.layer_id(),
                                self.id.with(("review-del", p.line, p.col)),
                                egui::PopupAnchor::Pointer,
                            )
                            .show(|ui| {
                                ui.label(egui::RichText::new("Deleted").small().color(c.dim));
                                ui.label(
                                    egui::RichText::new(&m.tip)
                                        .monospace()
                                        .strikethrough()
                                        .color(m.color),
                                );
                            });
                        }
                    }
                    ReviewKind::Comment => {}
                }
            }

            // Misspelled words: a wavy underline. The word being typed is
            // left alone until the cursor leaves it.
            if spell_on {
                let words = spell_lines
                    .entry(line)
                    .or_insert_with(|| vim.misspelled_on(buf, line));
                for (a, b, _) in words.iter() {
                    let (a2, b2) = ((*a).max(s), (*b).min(e));
                    if a2 >= b2 {
                        continue;
                    }
                    let typing = matches!(mode, Mode::Insert | Mode::Replace)
                        && vim.cursor.line == line
                        && vim.cursor.col >= *a
                        && vim.cursor.col <= *b;
                    if typing {
                        continue;
                    }
                    let x0 = tx + Self::x_of(&galley, a2 - s);
                    let x1 = tx + Self::x_of(&galley, b2 - s);
                    let base = y + row_h - 2.5;
                    let step = 2.0;
                    let mut pts = Vec::new();
                    let mut x = x0;
                    let mut up = true;
                    while x < x1 {
                        pts.push(egui::pos2(x, if up { base - 1.2 } else { base + 1.2 }));
                        x += step;
                        up = !up;
                    }
                    pts.push(egui::pos2(x1, if up { base - 1.2 } else { base + 1.2 }));
                    tp.add(egui::Shape::line(pts, Stroke::new(1.2, c.error)));
                }
            }
            if let Some((ml, mc)) = spell_menu_at
                && ml == line
                && mc >= s
                && (mc < e || (is_last_seg && mc <= e))
            {
                spell_anchor = Some((tx + Self::x_of(&galley, mc - s), y));
            }

            // Cursor
            let cur = vim.cursor;
            let on_this_row =
                cur.line == line && cur.col >= s && (cur.col < e || (is_last_seg && cur.col >= e));
            if on_this_row && mode != Mode::Command {
                let idx = cur.col - s;
                let x = tx + Self::x_of(&galley, idx.min(e - s));
                cursor_xy = Some((x, y));
                let ch = buf.char_at(cur);
                let w = ch
                    .map(|ch| {
                        ui.ctx()
                            .fonts_mut(|f| f.glyph_width(&font, if ch == '\t' { ' ' } else { ch }))
                    })
                    .unwrap_or(char_w)
                    .max(char_w * 0.5);
                let blink_on = true;
                if !focused || !active {
                    tp.rect_stroke(
                        Rect::from_min_size(egui::pos2(x, y + 1.0), egui::vec2(w, row_h - 2.0)),
                        0.0,
                        Stroke::new(1.0, c.faint),
                        egui::StrokeKind::Inside,
                    );
                } else if blink_on {
                    match mode {
                        Mode::Insert => {
                            tp.rect_filled(
                                Rect::from_min_size(
                                    egui::pos2(x - 1.0, y + 1.0),
                                    egui::vec2(2.0, row_h - 2.0),
                                ),
                                0.0,
                                c.accent,
                            );
                        }
                        Mode::Replace => {
                            tp.rect_filled(
                                Rect::from_min_size(
                                    egui::pos2(x, y + row_h - 3.0),
                                    egui::vec2(w, 2.5),
                                ),
                                0.0,
                                c.accent,
                            );
                        }
                        _ => {
                            let pending = !vim.pending_keys().is_empty();
                            let r = if pending {
                                Rect::from_min_size(
                                    egui::pos2(x, y + row_h * 0.5),
                                    egui::vec2(w, row_h * 0.5 - 1.0),
                                )
                            } else {
                                Rect::from_min_size(
                                    egui::pos2(x, y + 1.0),
                                    egui::vec2(w, row_h - 2.0),
                                )
                            };
                            tp.rect_filled(r, 0.0, c.accent);
                            if let Some(ch) = ch.filter(|ch| !ch.is_whitespace())
                                && !pending
                            {
                                tp.text(
                                    egui::pos2(x, gy),
                                    egui::Align2::LEFT_TOP,
                                    ch.to_string(),
                                    font.clone(),
                                    c.on_accent,
                                );
                            }
                        }
                    }
                }
            }
            // Others' cursors (live session).
            for rc in &self.remote {
                let p = rc.pos;
                let here =
                    p.line == line && p.col >= s && (p.col < e || (is_last_seg && p.col >= e));
                if !here {
                    continue;
                }
                let x = tx + Self::x_of(&galley, (p.col - s).min(e - s));
                tp.rect_filled(
                    Rect::from_min_size(egui::pos2(x - 1.0, y), egui::vec2(2.0, row_h)),
                    0.0,
                    rc.color,
                );
                remote_tags.push((egui::pos2(x - 1.0, y), rc.color, rc.name.clone()));
            }
            let _ = row_rect;
            row += 1;
        }

        // Others' names, over their cursors (under them on the top row).
        let tag_font = FontId::proportional((font_size * 0.7).max(9.0));
        for (at, color, name) in remote_tags {
            if name.is_empty() {
                continue;
            }
            let g = painter.layout_no_wrap(name, tag_font.clone(), c.bg);
            let size = g.size() + egui::vec2(6.0, 2.0);
            let top = if at.y - size.y >= rect.top() {
                at.y - size.y
            } else {
                at.y + row_h
            };
            let r = Rect::from_min_size(egui::pos2(at.x, top), size);
            tp.rect_filled(r, 2.0, color);
            tp.galley(r.min + egui::vec2(3.0, 1.0), g, c.bg);
        }

        // Scrollbar
        if content_h > rect.height() {
            let track = scrollbar_rect.shrink2(egui::vec2(2.0, 2.0));
            let frac_h = (rect.height() / (content_h + rect.height() * 0.5)).clamp(0.05, 1.0);
            let frac_y = self.scroll_y / (content_h + rect.height() * 0.5);
            let thumb = Rect::from_min_size(
                egui::pos2(track.left(), track.top() + frac_y * track.height()),
                egui::vec2(track.width(), frac_h * track.height()),
            );
            let col = if self.dragging_scrollbar || on_scrollbar {
                c.accent
            } else {
                c.border
            };
            painter.rect_filled(thumb, 3.0, col);
        }
        if hbar_shown {
            let track = hbar_rect.shrink2(egui::vec2(2.0, 2.0));
            let total = content_w.max(self.scroll_x + text_w);
            let frac_w = (text_w / total).clamp(0.05, 1.0);
            let frac_x = self.scroll_x / total;
            let thumb = Rect::from_min_size(
                egui::pos2(track.left() + frac_x * track.width(), track.top()),
                egui::vec2(frac_w * track.width(), track.height()),
            );
            let col = if self.dragging_hbar || on_hbar {
                c.accent
            } else {
                c.border
            };
            painter.rect_filled(thumb, 3.0, col);
        }
        self.menu_rect = None;
        if let (Some(menu), Some((cx, cy))) = (vim.completion(), cursor_xy)
            && focused
            && active
        {
            let menu = menu.clone();
            self.completion_menu(ui, buf, vim, &menu, c, &font, rect, (cx, cy), row_h, char_w);
        }
        if let (Some(menu), Some(at)) = (vim.spell_menu(), spell_anchor)
            && active
        {
            let menu = menu.clone();
            self.spell_menu_ui(ui, buf, vim, &menu, c, &font, rect, at, row_h, char_w);
        } else if spell_menu_at.is_some() && spell_anchor.is_none() {
            // Its word scrolled out of sight: a hidden menu must not keep
            // eating keys.
            vim.close_spell_menu();
        }
        if !focused && active {
            // Thin top border to hint the editor can be focused.
            painter.line_segment(
                [rect.left_top(), rect.right_top()],
                Stroke::new(1.0, c.border),
            );
        }
        out
    }
}

impl EditorView {
    /// Draw the completion menu below the cursor (above it when there is no
    /// room) and let the mouse pick an item.
    #[allow(clippy::too_many_arguments)]
    fn completion_menu(
        &mut self,
        ui: &mut egui::Ui,
        buf: &mut Buffer,
        vim: &mut Vim,
        menu: &crate::editor::vim::Completion,
        c: &Colors,
        font: &FontId,
        rect: Rect,
        (cx, cy): (f32, f32),
        row_h: f32,
        char_w: f32,
    ) {
        const ROWS: usize = 10;
        let n = menu.items.len();
        if n == 0 {
            return;
        }
        let shown = n.min(ROWS);
        match menu.selected {
            // A fresh menu shows its best matches.
            None => self.menu_top = 0,
            Some(s) if s < self.menu_top => self.menu_top = s,
            Some(s) if s >= self.menu_top + shown => self.menu_top = s + 1 - shown,
            _ => {}
        }
        self.menu_top = self.menu_top.min(n - shown);
        let items = &menu.items[self.menu_top..self.menu_top + shown];

        let detail_of = |it: &crate::editor::complete::Item| -> String {
            let d: String = it.detail.chars().take(40).collect();
            if it.detail.chars().count() > 40 {
                format!("{d}…")
            } else {
                d
            }
        };
        let pad = char_w * 0.8;
        let label_cols = items
            .iter()
            .map(|it| it.text.chars().count() + if it.arg { 2 } else { 0 })
            .max()
            .unwrap_or(0);
        let detail_cols = items
            .iter()
            .map(|it| detail_of(it).chars().count())
            .max()
            .unwrap_or(0);
        let gap = if detail_cols > 0 { 3 } else { 0 };
        // The footer says how to use the menu, since it opens by itself.
        let footer = true;
        let footer_text = match menu.selected {
            None if let Some((_, m)) = vim.macro_at_cursor(buf) => {
                format!("Tab: {} macro  ·  Ctrl+N choose", m.trigger)
            }
            None if vim.in_snippet(buf) => "Tab: next place  ·  Ctrl+N choose".to_string(),
            None if n == 1 => "Tab accept".to_string(),
            None => format!("{n} matches  ·  Tab / Shift+Tab choose"),
            Some(s) => format!("{} of {n}  ·  Tab next  ·  Enter accept", s + 1),
        };
        let footer_w = if footer {
            footer_text.chars().count() as f32 * char_w * 0.75 + pad * 2.0
        } else {
            0.0
        };
        let width = ((label_cols + gap + detail_cols) as f32 * char_w + pad * 2.0)
            .max(char_w * 16.0)
            .max(footer_w)
            .min(rect.width() - 8.0);
        let height = (shown as f32 + if footer { 0.8 } else { 0.0 }) * row_h + 6.0;

        // Line the item text up with the text being completed.
        let back = vim.cursor.col.saturating_sub(menu.start.col) as f32 * char_w;
        let mut x = cx - back - pad;
        x = x.min(rect.right() - width - 4.0).max(rect.left() + 4.0);
        let below = cy + row_h + 2.0;
        let y = if below + height <= rect.bottom() || cy - height - 2.0 < rect.top() {
            below
        } else {
            cy - height - 2.0
        };
        let frame = Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height));
        self.menu_rect = Some(frame);

        let painter = ui.painter_at(rect);
        painter.rect_filled(
            frame.translate(egui::vec2(2.0, 3.0)),
            4.0,
            Color32::from_black_alpha(60),
        );
        painter.rect_filled(frame, 4.0, c.deep);
        painter.rect_stroke(
            frame,
            4.0,
            Stroke::new(1.0, c.border),
            egui::StrokeKind::Inside,
        );

        // An item is chosen by pressing and releasing the primary button on
        // it, however long the press and however much the pointer wobbles
        // inside the item.
        let (pressed, released, pos) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
            )
        });
        let mut clicked = None;
        let mut pressed_item = None;
        for (k, it) in items.iter().enumerate() {
            let i = self.menu_top + k;
            let r = Rect::from_min_size(
                egui::pos2(frame.left() + 3.0, frame.top() + 3.0 + k as f32 * row_h),
                egui::vec2(frame.width() - 6.0, row_h),
            );
            // Sensing drags too keeps a moving press on the menu.
            let resp = ui.interact(r, self.id.with(("completion", k)), Sense::click_and_drag());
            let inside = pos.is_some_and(|p| r.contains(p));
            if pressed && inside && !self.mouse_blocked {
                pressed_item = Some(i);
            }
            let released_here = released && inside && self.menu_press_item == Some(i);
            let selected = Some(i) == menu.selected;
            if selected {
                painter.rect_filled(r, 3.0, c.accent);
            } else if resp.hovered() {
                painter.rect_filled(r, 3.0, c.raised);
            }
            if (resp.clicked_by(egui::PointerButton::Primary) && !self.mouse_blocked)
                || released_here
            {
                clicked = Some(i);
            }
            let (fg, dim) = if selected {
                (c.on_accent, c.on_accent)
            } else {
                (c.fg, c.dim)
            };
            let ty = r.center().y;
            let label = painter.text(
                egui::pos2(r.left() + pad - 3.0, ty),
                egui::Align2::LEFT_CENTER,
                &it.text,
                font.clone(),
                fg,
            );
            if it.arg {
                painter.text(
                    egui::pos2(label.right(), ty),
                    egui::Align2::LEFT_CENTER,
                    "{}",
                    font.clone(),
                    dim,
                );
            }
            let detail = detail_of(it);
            if !detail.is_empty() {
                painter.text(
                    egui::pos2(r.right() - pad + 3.0, ty),
                    egui::Align2::RIGHT_CENTER,
                    detail,
                    FontId::monospace(font.size * 0.85),
                    dim,
                );
            }
        }
        if footer {
            painter.text(
                egui::pos2(frame.center().x, frame.bottom() - row_h * 0.4 - 2.0),
                egui::Align2::CENTER_CENTER,
                footer_text,
                FontId::monospace(font.size * 0.75),
                c.faint,
            );
        }
        if pressed {
            self.menu_press_item = pressed_item;
        } else if released {
            self.menu_press_item = None;
        }
        if let Some(i) = clicked {
            self.menu_press_item = None;
            vim.completion_select(i);
            vim.completion_accept(buf);
            self.request_focus = true;
            ui.ctx().request_repaint();
        }
    }
}

impl EditorView {
    /// The spelling suggestions under the word (above it if there is no
    /// room): numbered replacements, then "Add to dictionary".
    #[allow(clippy::too_many_arguments)]
    fn spell_menu_ui(
        &mut self,
        ui: &mut egui::Ui,
        buf: &mut Buffer,
        vim: &mut Vim,
        menu: &crate::editor::vim::SpellMenu,
        c: &Colors,
        font: &FontId,
        rect: Rect,
        (ax, ay): (f32, f32),
        row_h: f32,
        char_w: f32,
    ) {
        let mut labels: Vec<String> = menu
            .items
            .iter()
            .enumerate()
            .map(|(i, w)| {
                if i < 9 {
                    format!("{}  {w}", i + 1)
                } else {
                    format!("   {w}")
                }
            })
            .collect();
        let add_key = menu.items.len() + 1;
        labels.push(if add_key <= 9 {
            format!("{add_key}  + Add \"{}\" to dictionary", menu.word)
        } else {
            format!("   + Add \"{}\" to dictionary", menu.word)
        });
        let header = if menu.items.is_empty() {
            Some(if menu.misspelled {
                "No suggestions".to_string()
            } else {
                "Spelled correctly".to_string()
            })
        } else {
            None
        };
        let footer = "j/k or Tab · Enter · Esc";
        let pad = char_w * 0.8;
        let cols = labels
            .iter()
            .map(|l| l.chars().count())
            .chain(header.iter().map(|h| h.chars().count()))
            .max()
            .unwrap_or(0) as f32;
        let footer_w = footer.chars().count() as f32 * char_w * 0.75 + pad * 2.0;
        let width = (cols * char_w + pad * 2.0)
            .max(footer_w)
            .max(char_w * 16.0)
            .min(rect.width() - 8.0);
        let head_rows = if header.is_some() { 1.0 } else { 0.0 };
        let height = (labels.len() as f32 + head_rows + 0.8) * row_h + 6.0;
        let x = (ax - pad)
            .min(rect.right() - width - 4.0)
            .max(rect.left() + 4.0);
        let below = ay + row_h + 2.0;
        let y = if below + height <= rect.bottom() || ay - height - 2.0 < rect.top() {
            below
        } else {
            ay - height - 2.0
        };
        let frame = Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height));
        self.menu_rect = Some(frame);

        let painter = ui.painter_at(rect);
        painter.rect_filled(
            frame.translate(egui::vec2(2.0, 3.0)),
            4.0,
            Color32::from_black_alpha(60),
        );
        painter.rect_filled(frame, 4.0, c.deep);
        painter.rect_stroke(
            frame,
            4.0,
            Stroke::new(1.0, c.border),
            egui::StrokeKind::Inside,
        );
        let top = frame.top() + 3.0 + head_rows * row_h;
        if let Some(h) = &header {
            painter.text(
                egui::pos2(frame.left() + pad, frame.top() + 3.0 + row_h * 0.5),
                egui::Align2::LEFT_CENTER,
                h,
                font.clone(),
                c.faint,
            );
        }

        let (pressed, released, pos) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
            )
        });
        let mut clicked = None;
        let mut pressed_item = None;
        let add_row = labels.len() - 1;
        for (i, label) in labels.iter().enumerate() {
            let r = Rect::from_min_size(
                egui::pos2(frame.left() + 3.0, top + i as f32 * row_h),
                egui::vec2(frame.width() - 6.0, row_h),
            );
            let resp = ui.interact(r, self.id.with(("spell", i)), Sense::click_and_drag());
            let inside = pos.is_some_and(|p| r.contains(p));
            if pressed && inside && !self.mouse_blocked {
                pressed_item = Some(i);
            }
            let released_here = released && inside && self.menu_press_item == Some(i);
            let selected = i == menu.selected;
            if selected {
                painter.rect_filled(r, 3.0, c.accent);
            } else if resp.hovered() {
                painter.rect_filled(r, 3.0, c.raised);
            }
            if (resp.clicked_by(egui::PointerButton::Primary) && !self.mouse_blocked)
                || released_here
            {
                clicked = Some(i);
            }
            let color = if selected {
                c.on_accent
            } else if i == add_row {
                c.dim
            } else {
                c.fg
            };
            painter.text(
                egui::pos2(r.left() + pad - 3.0, r.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                font.clone(),
                color,
            );
        }
        painter.text(
            egui::pos2(frame.left() + pad, frame.bottom() - 3.0 - row_h * 0.4),
            egui::Align2::LEFT_CENTER,
            footer,
            FontId::monospace(font.size * 0.75),
            c.faint,
        );
        if pressed {
            self.menu_press_item = pressed_item;
        } else if released {
            self.menu_press_item = None;
        }
        if let Some(i) = clicked {
            self.menu_press_item = None;
            vim.spell_menu_accept(buf, i);
            self.request_focus = true;
            ui.ctx().request_repaint();
        }
    }
}

fn text_area(rect: Rect, scrollbar_w: f32) -> Rect {
    Rect::from_min_max(
        rect.min,
        egui::pos2(rect.right() - scrollbar_w, rect.bottom()),
    )
}

/// Read the system clipboard through wl-clipboard (Omarchy runs Wayland).
const EDITOR_KEYS: &str = "omatex-editor-has-keyboard";

/// Whether the editor had the keyboard in the last frame (and so gets
/// Ctrl+V as a key). Clears the flag; the editor sets it again each frame.
pub fn editor_had_keyboard(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique(EDITOR_KEYS)))
        .unwrap_or(false)
}

pub fn read_clipboard() -> Option<String> {
    let out = std::process::Command::new("wl-paste")
        .args(["--no-newline", "--type", "text/plain;charset=utf-8"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .or_else(|_| {
            std::process::Command::new("wl-paste")
                .arg("--no-newline")
                .stdin(std::process::Stdio::null())
                .output()
        })
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout)
        .ok()
        .map(|s| s.replace("\r\n", "\n"))
}

pub fn write_clipboard(ctx: &egui::Context, text: String) {
    // Prefer wl-copy (it keeps serving the selection after we exit); fall
    // back to egui's clipboard.
    let ok = std::process::Command::new("wl-copy")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(text.as_bytes())?;
            }
            // wl-copy forks into the background; reap the parent.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        })
        .is_ok();
    if !ok {
        ctx.copy_text(text);
    }
}

#[cfg(test)]
mod menu_mouse_tests {
    //! The completion menu covers text. Pointer input on it must never reach
    //! the text underneath (which would move the cursor to another line).
    use super::*;
    use crate::theme::Palette;

    struct Rig {
        ctx: egui::Context,
        view: EditorView,
        vim: Vim,
        buf: Buffer,
        colors: Colors,
        time: f64,
    }

    impl Rig {
        fn new(text: &str) -> Self {
            let mut vim = Vim::new();
            vim.opts.unnamedplus = false;
            Rig {
                ctx: egui::Context::default(),
                view: EditorView::new(Id::new("editor")),
                vim,
                buf: Buffer::from_str(text),
                colors: Colors::from_palette(&Palette::fallback()),
                time: 0.0,
            }
        }

        fn frame(&mut self, dt: f64, events: Vec<egui::Event>) {
            self.time += dt;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 700.0))),
                time: Some(self.time),
                focused: true,
                events,
                ..Default::default()
            };
            let (view, vim, buf, c) = (&mut self.view, &mut self.vim, &mut self.buf, &self.colors);
            let mut out = self.ctx.run_ui(input, |ui| {
                view.show(ui, buf, vim, c, 14.0, true);
            });
            // No renderer here: drop the font texture updates.
            out.textures_delta.clear();
        }

        fn keys(&mut self, s: &str) {
            for ch in s.chars() {
                let k = if ch == '\t' { Key::Tab } else { Key::Char(ch) };
                self.vim.handle_key(&mut self.buf, k, &mut || None);
            }
        }

        /// Open the `\sec` menu on a new line after line `line` (0-based)
        /// and return the centre of menu item `item`.
        fn open_menu(&mut self, line: usize, item: usize) -> Pos2 {
            for _ in 0..3 {
                self.frame(0.016, vec![]);
            }
            self.keys(&format!("{}Go\\sec\t", line + 1));
            self.frame(0.016, vec![]);
            self.frame(0.016, vec![]);
            let n = self.vim.completion().expect("menu is open").items.len();
            let r = self.view.menu_rect.expect("menu is drawn");
            let shown = n.min(10) as f32;
            let footer = if n > 10 { 0.8 } else { 0.0 };
            let row_h = (r.height() - 6.0) / (shown + footer);
            egui::pos2(r.left() + 30.0, r.top() + 3.0 + row_h * (item as f32 + 0.5))
        }

        fn button(&mut self, dt: f64, pos: Pos2, pressed: bool) {
            self.frame(
                dt,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }],
            );
        }

        fn moved(&mut self, dt: f64, pos: Pos2) {
            self.frame(dt, vec![egui::Event::PointerMoved(pos)]);
        }
    }

    const TEXT: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\nn\no\np";

    fn check_accepted(rig: &Rig, line: usize, text: &str) {
        assert_eq!(rig.vim.cursor.line, line, "the cursor left its line");
        assert_eq!(rig.vim.mode(), Mode::Insert);
        assert!(rig.vim.completion().is_none());
        assert_eq!(rig.buf.line_string(line), text);
    }

    #[test]
    fn a_wobbly_click_on_the_menu_accepts_the_item() {
        let mut rig = Rig::new(TEXT);
        let p = rig.open_menu(2, 3); // the 4th item is \subsection
        rig.moved(0.016, p);
        rig.button(0.016, p, true);
        // The pointer drifts while the button is down: egui calls this a drag.
        rig.moved(0.016, p + egui::vec2(9.0, 2.0));
        rig.moved(0.016, p + egui::vec2(14.0, 3.0));
        rig.button(0.016, p + egui::vec2(14.0, 3.0), false);
        rig.frame(0.016, vec![]);
        check_accepted(&rig, 3, "\\subsection{}");
    }

    #[test]
    fn a_long_press_on_the_menu_accepts_the_item() {
        let mut rig = Rig::new(TEXT);
        let p = rig.open_menu(5, 1); // \section*
        rig.moved(0.016, p);
        rig.button(0.016, p, true);
        rig.frame(1.5, vec![]);
        rig.button(0.016, p, false);
        rig.frame(0.016, vec![]);
        check_accepted(&rig, 6, "\\section*");
    }

    #[test]
    fn a_quick_click_on_the_menu_accepts_the_item() {
        let mut rig = Rig::new(TEXT);
        let p = rig.open_menu(0, 0);
        rig.moved(0.016, p);
        rig.button(0.016, p, true);
        rig.button(0.05, p, false);
        rig.frame(0.016, vec![]);
        check_accepted(&rig, 1, "\\section{}");
    }

    #[test]
    fn dragging_off_the_menu_does_not_touch_the_text() {
        let mut rig = Rig::new(TEXT);
        let p = rig.open_menu(2, 2);
        let menu = rig.view.menu_rect.unwrap();
        rig.moved(0.016, p);
        rig.button(0.016, p, true);
        // Drag well past the menu over the text, and let go there.
        let away = egui::pos2(menu.right() + 200.0, menu.bottom() + 60.0);
        rig.moved(0.016, p + egui::vec2(40.0, 30.0));
        rig.moved(0.016, away);
        rig.button(0.016, away, false);
        rig.frame(0.016, vec![]);
        assert_eq!(rig.vim.cursor.line, 3, "the cursor left its line");
        assert_eq!(rig.vim.mode(), Mode::Insert);
        assert_eq!(rig.buf.line_string(3), "\\sec");
    }

    #[test]
    fn the_wheel_over_the_menu_moves_the_selection_not_the_text() {
        let mut rig = Rig::new(TEXT);
        let p = rig.open_menu(2, 4);
        rig.moved(0.016, p);
        let scroll_before = rig.view.scroll_y;
        rig.frame(
            0.016,
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -1.0),
                modifiers: Default::default(),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            }],
        );
        for _ in 0..30 {
            rig.frame(0.016, vec![]);
        }
        assert_eq!(rig.vim.completion().unwrap().selected, Some(1));
        assert_eq!(rig.view.scroll_y, scroll_before);
        assert_eq!(rig.vim.cursor.line, 3);
    }
}

#[cfg(test)]
mod typing_mouse_tests {
    //! Typing (Space and Enter included) and stuck buttons must not move the
    //! cursor to wherever the mouse pointer happens to be; real clicks must.
    use super::*;
    use crate::theme::Palette;

    struct Rig {
        ctx: egui::Context,
        view: EditorView,
        vim: Vim,
        buf: Buffer,
        colors: Colors,
        time: f64,
    }

    impl Rig {
        fn new(text: &str) -> Self {
            let mut vim = Vim::new();
            vim.opts.unnamedplus = false;
            let mut r = Rig {
                ctx: egui::Context::default(),
                view: EditorView::new(Id::unique("editor")),
                vim,
                buf: Buffer::from_str(text),
                colors: Colors::from_palette(&Palette::fallback()),
                time: 0.0,
            };
            for _ in 0..3 {
                r.frame(0.016, vec![]);
            }
            r
        }

        fn frame(&mut self, dt: f64, events: Vec<egui::Event>) {
            self.time += dt;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 700.0))),
                time: Some(self.time),
                focused: true,
                events,
                ..Default::default()
            };
            let (view, vim, buf, c) = (&mut self.view, &mut self.vim, &mut self.buf, &self.colors);
            let mut out = self.ctx.run_ui(input, |ui| {
                view.show(ui, buf, vim, c, 14.0, true);
            });
            out.textures_delta.clear();
        }

        /// Type through the window, as the keyboard does.
        fn typed(&mut self, dt: f64, text: &str) {
            for ch in text.chars() {
                self.frame(dt, vec![egui::Event::Text(ch.to_string())]);
            }
        }

        fn button(&mut self, dt: f64, pos: Pos2, pressed: bool) {
            self.frame(
                dt,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }],
            );
        }

        fn moved(&mut self, dt: f64, pos: Pos2) {
            self.frame(dt, vec![egui::Event::PointerMoved(pos)]);
        }

        /// A point in the middle of the text on `line`.
        fn point_on(&self, line: usize) -> Pos2 {
            let r = self.ctx.content_rect();
            let row_h = self.view.row_h_for_tests();
            egui::pos2(r.left() + 120.0, r.top() + row_h * (line as f32 + 0.5))
        }
    }

    const TEXT: &str = "first line\nsecond line\nthird line\nfourth line";

    fn click_with(r: &mut Rig, pos: Pos2, button: egui::PointerButton) {
        for pressed in [true, false] {
            r.frame(
                0.05,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        r.frame(0.05, vec![]);
    }

    #[test]
    fn right_click_a_misspelled_word_and_pick_a_suggestion() {
        let dir = tempfile::tempdir().unwrap();
        let Ok(sp) = crate::spell::Spell::load("en_US", &dir.path().join("w.txt")) else {
            return;
        };
        let mut r = Rig::new("I will recieve it\nall fine here");
        r.vim.spell = Some(std::rc::Rc::new(sp));
        r.vim.spell_file = true;
        r.frame(0.05, vec![]);
        let y = r.point_on(0).y;
        let left = r.ctx.content_rect().left();
        // Right-clicks on correct words open nothing; on "recieve" they do.
        let mut opened = None;
        for x in (0..400).step_by(4) {
            click_with(
                &mut r,
                egui::pos2(left + x as f32, y),
                egui::PointerButton::Secondary,
            );
            if let Some(m) = r.vim.spell_menu() {
                opened = Some((x, m.clone()));
                break;
            }
        }
        let (x, m) = opened.expect("no menu opened");
        assert!(x > 0);
        assert_eq!((m.word.as_str(), m.start), ("recieve", 7));
        assert_eq!(r.vim.cursor, Pos::new(0, 7));
        assert_eq!(r.buf.line_string(0), "I will recieve it");
        // Click the suggestion "receive" in the menu.
        let i = m.items.iter().position(|w| w == "receive").unwrap();
        let frame = r.view.menu_rect.expect("menu drawn");
        let row_h = r.view.row_h_for_tests();
        let p = egui::pos2(
            frame.center().x,
            frame.top() + 3.0 + (i as f32 + 0.5) * row_h,
        );
        click_with(&mut r, p, egui::PointerButton::Primary);
        assert_eq!(r.buf.line_string(0), "I will receive it");
        assert!(r.vim.spell_menu().is_none());
        assert_eq!(r.vim.cursor, Pos::new(0, 7));
        // A menu whose word scrolls out of sight closes.
        r.vim.spell_menu_accept(&mut r.buf, usize::MAX);
        r.buf = Buffer::from_str(&format!("I will recieve it{}", "\nline".repeat(200)));
        r.frame(0.05, vec![]);
        assert!(r.vim.speller().is_some());
        r.vim.cursor = Pos::new(0, 8);
        r.frame(0.05, key_events(egui::Key::Z, Some("z")));
        r.frame(0.05, key_events(egui::Key::Equals, Some("=")));
        assert!(r.vim.spell_menu().is_some());
        // Scroll the text with the wheel, away from the menu.
        let far = egui::pos2(r.ctx.content_rect().right() - 60.0, r.point_on(20).y);
        r.moved(0.05, far);
        for _ in 0..10 {
            r.frame(
                0.016,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, -10.0),
                    modifiers: Default::default(),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                }],
            );
        }
        for _ in 0..30 {
            r.frame(0.016, vec![]);
        }
        assert!(r.view.scroll_y > 100.0);
        assert!(r.vim.spell_menu().is_none(), "a hidden menu stayed open");
        // A right-click on a correct word does nothing.
        let p1 = r.point_on(1);
        click_with(&mut r, p1, egui::PointerButton::Secondary);
        assert!(r.vim.spell_menu().is_none());
    }

    /// A key as the window delivers it: the key press, plus its text.
    fn key_events(key: egui::Key, text: Option<&str>) -> Vec<egui::Event> {
        let mut v = vec![egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }];
        if let Some(t) = text {
            v.push(egui::Event::Text(t.to_string()));
        }
        v
    }

    #[test]
    fn ctrl_v_starts_a_block_selection() {
        let mut r = Rig::new(TEXT);
        r.frame(0.05, vec![]);
        let ctrl = |key: egui::Key| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            // As the window reports Ctrl on Linux.
            modifiers: egui::Modifiers {
                ctrl: true,
                command: true,
                ..Default::default()
            },
        };
        // The editor has the keyboard, so Ctrl+V stays a key; Ctrl+C and
        // Ctrl+X still become copy and cut.
        let mut raw = egui::RawInput {
            events: vec![ctrl(egui::Key::C), ctrl(egui::Key::X), ctrl(egui::Key::V)],
            ..Default::default()
        };
        crate::app::clipboard_keys(&r.ctx, &mut raw);
        assert!(matches!(raw.events[0], egui::Event::Copy));
        assert!(matches!(raw.events[1], egui::Event::Cut));
        assert!(matches!(
            raw.events[2],
            egui::Event::Key {
                key: egui::Key::V,
                ..
            }
        ));
        // The flag is used up: without an editor frame, Ctrl+C is copy.
        let mut raw = egui::RawInput {
            events: vec![ctrl(egui::Key::C)],
            ..Default::default()
        };
        crate::app::clipboard_keys(&r.ctx, &mut raw);
        assert!(matches!(raw.events[0], egui::Event::Copy));
        assert!(!editor_had_keyboard(&r.ctx));

        r.frame(0.05, vec![ctrl(egui::Key::V)]);
        assert_eq!(r.vim.mode(), Mode::VisualBlock);
        r.typed(0.05, "jll");
        let sel = r.vim.selection().unwrap();
        assert_eq!(sel.block, Some((0, 2)));
        r.typed(0.05, "d");
        assert_eq!(r.buf.line_string(0), "st line");
        assert_eq!(r.buf.line_string(1), "ond line");
    }

    #[test]
    fn space_and_enter_in_insert_mode_do_not_move_the_cursor_to_the_pointer() {
        let mut r = Rig::new(TEXT);
        r.typed(0.1, "A");
        // The pointer rests over line 2 and has not been touched for a while.
        let p = r.point_on(2);
        r.moved(0.1, p);
        r.frame(2.0, vec![]);
        r.typed(1.0, "ab");
        r.frame(1.0, key_events(egui::Key::Space, Some(" ")));
        r.typed(1.0, "cd");
        assert_eq!(
            r.vim.cursor.line, 0,
            "Space moved the cursor to the pointer"
        );
        assert_eq!(r.buf.line_string(0), "first lineab cd");
        r.frame(1.0, key_events(egui::Key::Enter, None));
        r.typed(1.0, "ef");
        assert_eq!(
            r.vim.cursor.line, 1,
            "Enter moved the cursor to the pointer"
        );
        assert_eq!(r.buf.line_string(1), "ef");
        assert_eq!(r.buf.line_string(3), "third line");
    }

    /// Insert mode at the end of line 0, with the pointer resting on line 2.
    fn typing_on_line_0() -> (Rig, Pos2) {
        let mut r = Rig::new(TEXT);
        r.typed(0.1, "A");
        let p = r.point_on(2);
        r.moved(0.1, p);
        r.typed(0.12, "xyz");
        assert_eq!((r.vim.cursor.line, r.vim.mode()), (0, Mode::Insert));
        (r, p)
    }

    #[test]
    fn a_click_right_after_typing_moves_the_cursor() {
        let (mut r, p) = typing_on_line_0();
        r.button(0.08, p, true);
        r.button(0.04, p, false);
        r.typed(0.12, "!");
        assert_eq!(r.vim.cursor.line, 2);
        assert_eq!(r.buf.line_string(0), "first linexyz");
        assert!(r.buf.line_string(2).contains('!'));
    }

    #[test]
    fn a_click_after_a_pause_still_moves_the_cursor() {
        let (mut r, p) = typing_on_line_0();
        r.frame(1.0, vec![]);
        r.button(0.016, p, true);
        r.button(0.05, p, false);
        r.frame(0.016, vec![]);
        assert_eq!(r.vim.cursor.line, 2);
        // Clicking straight away again works too (no typing in between).
        let q = r.point_on(1);
        r.moved(0.1, q);
        r.button(0.016, q, true);
        r.button(0.05, q, false);
        r.frame(0.016, vec![]);
        assert_eq!(r.vim.cursor.line, 1);
    }

    #[test]
    fn a_drag_after_a_pause_still_selects() {
        let mut r = Rig::new(TEXT);
        r.frame(1.0, vec![]);
        let (a, b) = (r.point_on(1), r.point_on(3));
        r.moved(0.016, a);
        r.button(0.016, a, true);
        for k in 1..=10 {
            r.moved(0.016, a + (b - a) * (k as f32 / 10.0));
        }
        r.button(0.05, b, false);
        r.frame(0.016, vec![]);
        assert_eq!(r.vim.cursor.line, 3);
        assert!(matches!(
            r.vim.mode(),
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock
        ));
    }

    #[test]
    fn typing_ends_a_held_press() {
        let mut r = Rig::new(TEXT);
        r.frame(1.0, vec![]);
        // Click on line 1 to put the cursor there, then type with the button
        // still held (a palm resting on the touchpad after a tap-and-drag).
        r.typed(0.1, "i");
        r.frame(1.0, vec![]);
        let a = r.point_on(1);
        r.moved(0.016, a);
        r.button(0.016, a, true);
        r.typed(0.1, "Q");
        let line = r.vim.cursor.line;
        r.moved(0.05, r.point_on(3));
        r.typed(0.1, "R");
        r.moved(0.05, r.point_on(0));
        r.typed(0.1, "S");
        assert_eq!(r.vim.cursor.line, line, "the cursor followed the pointer");
        assert!(
            r.buf.line_string(line).contains("QRS"),
            "{:?}",
            r.buf.line_string(line)
        );
        // After letting go, the next click works normally.
        r.button(0.05, r.point_on(0), false);
        r.frame(1.0, vec![]);
        let c = r.point_on(2);
        r.moved(0.016, c);
        r.button(0.016, c, true);
        r.button(0.05, c, false);
        r.frame(0.016, vec![]);
        assert_eq!(r.vim.cursor.line, 2);
    }

    #[test]
    fn a_release_lost_while_unfocused_does_not_glue_the_cursor_to_the_pointer() {
        let mut r = Rig::new(TEXT);
        r.typed(0.1, "i");
        r.frame(1.0, vec![]);
        let a = r.point_on(1);
        r.moved(0.016, a);
        r.button(0.016, a, true);
        r.button(0.05, a, false);
        r.frame(1.0, vec![]);
        assert_eq!(r.vim.cursor.line, 1);
        r.button(0.016, a, true);
        // The window loses focus before the release arrives (a workspace
        // switch, a dialog): the release is never delivered.
        r.frame(0.05, vec![egui::Event::WindowFocused(false)]);
        r.frame(2.0, vec![egui::Event::WindowFocused(true)]);
        r.moved(0.05, r.point_on(3));
        r.frame(1.0, vec![]);
        r.typed(0.1, "Z");
        r.moved(0.05, r.point_on(0));
        r.frame(1.0, vec![]);
        r.typed(0.1, "Y");
        assert_eq!(r.vim.cursor.line, 1, "the cursor followed the pointer");
        assert!(
            r.buf.line_string(1).contains("ZY"),
            "{:?}",
            r.buf.line_string(1)
        );
    }
}

#[cfg(test)]
mod plain_key_tests {
    use super::*;
    use crate::editor::vim::{Move, Plain};

    fn press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn without_vim_keys_mean_what_they_mean_in_other_editors() {
        use egui::{Key as K, Modifiers as M};
        let mv = |to, select| Key::Plain(Plain::Move { to, select });
        let keys = EditorView::translate_plain(&[
            press(K::ArrowLeft, M::SHIFT),
            press(K::ArrowRight, M::CTRL),
            press(K::ArrowLeft, M::CTRL | M::SHIFT),
            press(K::End, M::CTRL),
            press(K::Home, M::SHIFT),
            press(K::ArrowDown, M::NONE),
            press(K::A, M::CTRL),
            press(K::Z, M::CTRL),
            press(K::Z, M::CTRL | M::SHIFT),
            press(K::Y, M::CTRL),
            press(K::F, M::CTRL),
            press(K::F3, M::NONE),
            press(K::F3, M::SHIFT),
            press(K::Backspace, M::CTRL),
            press(K::Escape, M::NONE),
            egui::Event::Copy,
            egui::Event::Cut,
            egui::Event::Paste("p".into()),
            egui::Event::Text("x".into()),
            // Completion keys still reach the engine.
            press(K::N, M::CTRL),
        ]);
        assert_eq!(
            keys,
            vec![
                mv(Move::Left, true),
                mv(Move::WordRight, false),
                mv(Move::WordLeft, true),
                mv(Move::DocEnd, false),
                mv(Move::LineStart, true),
                Key::Down,
                Key::Plain(Plain::SelectAll),
                Key::Plain(Plain::Undo),
                Key::Plain(Plain::Redo),
                Key::Plain(Plain::Redo),
                Key::Plain(Plain::Find),
                Key::Plain(Plain::FindNext(true)),
                Key::Plain(Plain::FindNext(false)),
                Key::Plain(Plain::DeleteWordBack),
                Key::Esc,
                Key::Plain(Plain::Copy),
                Key::Plain(Plain::Cut),
                Key::Paste("p".into()),
                Key::Char('x'),
                Key::Ctrl('n'),
            ]
        );
    }
}

#[cfg(test)]
mod sideways_tests {
    //! With wrapping off, long lines scroll sideways: with the cursor, the
    //! wheel and the scrollbar, and clicks land on the text shown. Also what
    //! a double-click reports (the workspace then shows it in the PDF).
    use super::*;
    use crate::theme::Palette;

    struct Rig {
        ctx: egui::Context,
        view: EditorView,
        vim: Vim,
        buf: Buffer,
        colors: Colors,
        time: f64,
        /// The last frame reported a double-click.
        double_clicked: bool,
        /// Draw something else in the editor's place, as the projects
        /// list is before a project opens.
        hidden: bool,
    }

    const W: f32 = 900.0;
    const H: f32 = 700.0;

    impl Rig {
        fn new(text: &str, wrap: bool) -> Self {
            let mut vim = Vim::new();
            vim.opts.unnamedplus = false;
            vim.opts.wrap = wrap;
            let mut rig = Rig {
                ctx: egui::Context::default(),
                view: EditorView::new(Id::unique("editor")),
                vim,
                buf: Buffer::from_str(text),
                colors: Colors::from_palette(&Palette::fallback()),
                time: 0.0,
                double_clicked: false,
                hidden: false,
            };
            for _ in 0..3 {
                rig.frame(vec![]);
            }
            rig
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.time += 0.016;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(W, H))),
                time: Some(self.time),
                focused: true,
                events,
                ..Default::default()
            };
            let (view, vim, buf, c) = (&mut self.view, &mut self.vim, &mut self.buf, &self.colors);
            let mut dbl = false;
            let hidden = self.hidden;
            let mut out = self.ctx.run_ui(input, |ui| {
                if hidden {
                    let r = ui.max_rect();
                    ui.interact(r, ui.scope_id().with("something else"), Sense::click());
                } else {
                    dbl = view.show(ui, buf, vim, c, 14.0, true).double_clicked;
                }
            });
            out.textures_delta.clear();
            self.double_clicked = dbl;
        }

        fn keys(&mut self, s: &str) {
            for ch in s.chars() {
                self.vim
                    .handle_key(&mut self.buf, Key::Char(ch), &mut || None);
            }
            self.frame(vec![]);
        }

        fn click(&mut self, pos: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![press(true)]);
            self.frame(vec![press(false)]);
            self.frame(vec![]);
        }

        /// Turns the wheel sideways (as Shift+wheel or a touchpad does)
        /// with the pointer at `pos`, and lets the smoothing run out.
        fn wheel_sideways(&mut self, pos: Pos2, notches: f32) {
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(notches, 0.0),
                modifiers: Default::default(),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            }]);
            for _ in 0..60 {
                self.frame(vec![]);
            }
        }

        fn char_w(&self) -> f32 {
            self.ctx
                .fonts_mut(|f| f.glyph_width(&FontId::monospace(14.0), 'M'))
        }

        /// A point on the first line, `x` from the left of the window.
        fn on_first_line(&self, x: f32) -> Pos2 {
            egui::pos2(x, self.view.top + self.view.row_h_for_tests() * 0.5)
        }
    }

    fn long_line() -> String {
        let words: Vec<String> = (0..80).map(|i| format!("w{i:02}")).collect();
        format!("{}\nshort\n", words.join(" "))
    }

    #[test]
    fn the_view_follows_the_cursor_along_a_long_line() {
        let mut rig = Rig::new(&long_line(), false);
        assert_eq!(rig.view.scroll_x, 0.0);
        rig.keys("$");
        let end = rig.buf.line_len(0) - 1;
        assert_eq!(rig.vim.cursor, Pos::new(0, end));
        assert!(
            rig.view.scroll_x > 0.0,
            "the end of the line is out of sight"
        );
        // The cursor is in sight, near the right edge.
        let shown_at = end as f32 * rig.char_w() - rig.view.scroll_x;
        assert!(
            shown_at > W * 0.5 && shown_at < W,
            "the cursor is at {shown_at}"
        );
        rig.keys("0");
        assert_eq!(rig.view.scroll_x, 0.0, "back at the start of the line");
        // Going down to a short line brings its text back into view.
        rig.keys("$j");
        assert_eq!(rig.vim.cursor.line, 1);
        assert_eq!(rig.view.scroll_x, 0.0);
    }

    #[test]
    fn the_wheel_scrolls_sideways_and_clicks_land_on_the_text_shown() {
        let mut rig = Rig::new(&long_line(), false);
        let p = rig.on_first_line(400.0);
        rig.click(p);
        let before = rig.vim.cursor;
        assert_eq!(before.line, 0);
        // The wheel moves the text, not the cursor.
        rig.wheel_sideways(p, -4.0);
        let dx = rig.view.scroll_x;
        assert!(dx > 0.0, "the wheel scrolled sideways");
        assert_eq!(rig.vim.cursor, before);
        // The same spot now shows text further along the line.
        rig.click(p);
        let moved = (dx / rig.char_w()).round() as usize;
        let col = rig.vim.cursor.col;
        assert!(
            col.abs_diff(before.col + moved) <= 1,
            "clicked column {col}, expected about {}",
            before.col + moved
        );
        // A click must not scroll the view back.
        assert_eq!(rig.view.scroll_x, dx);
    }

    #[test]
    fn the_scrollbar_drags_and_clicks_on_it_leave_the_cursor() {
        let mut rig = Rig::new(&long_line(), false);
        let cursor = rig.vim.cursor;
        // The bar runs along the bottom of the text.
        let y = rig.view.top + (H - rig.view.top) - 4.0;
        let x0 = W * 0.2;
        rig.click(egui::pos2(x0, y));
        assert_eq!(
            rig.vim.cursor, cursor,
            "a click on the bar moved the cursor"
        );
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let start = egui::pos2(x0, y);
        let end = egui::pos2(W - 40.0, y);
        rig.frame(vec![egui::Event::PointerMoved(start)]);
        rig.frame(vec![press(start, true)]);
        for k in 1..=10 {
            let p = start + (end - start) * (k as f32 / 10.0);
            rig.frame(vec![egui::Event::PointerMoved(p)]);
        }
        rig.frame(vec![press(end, false)]);
        rig.frame(vec![]);
        assert!(
            rig.view.scroll_x > 0.0,
            "dragging the bar scrolled the text"
        );
        assert_eq!(rig.vim.cursor, cursor, "dragging the bar moved the cursor");
    }

    #[test]
    fn wrapped_lines_never_scroll_sideways() {
        let mut rig = Rig::new(&long_line(), true);
        rig.keys("$");
        assert_eq!(rig.view.scroll_x, 0.0);
        let p = rig.on_first_line(400.0);
        rig.wheel_sideways(p, -4.0);
        assert_eq!(rig.view.scroll_x, 0.0);
    }

    #[test]
    fn turning_wrapping_on_brings_the_text_back() {
        let mut rig = Rig::new(&long_line(), false);
        rig.keys("$");
        assert!(rig.view.scroll_x > 0.0);
        rig.vim.opts.wrap = true;
        rig.frame(vec![]);
        assert_eq!(rig.view.scroll_x, 0.0);
    }

    #[test]
    fn a_double_click_selects_the_word_and_says_so() {
        let mut rig = Rig::new("alpha beta gamma\nsecond line\n", true);
        let cw = rig.char_w();
        // Where "beta" (columns 7 to 10) is drawn: a click near the left of
        // the text tells which column is there; the font is monospaced.
        rig.click(rig.on_first_line(80.0));
        let k = rig.vim.cursor.col as f32;
        let x = 80.0 + (8.0 - k) * cw;
        rig.click(rig.on_first_line(x));
        assert!(
            (7..=10).contains(&rig.vim.cursor.col),
            "aimed at \"beta\", got column {}",
            rig.vim.cursor.col
        );
        assert!(!rig.double_clicked, "a single click is not a double-click");
        let p = rig.on_first_line(x);
        let press = |pressed| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        // Wait past the last click, then two quick ones.
        for _ in 0..40 {
            rig.frame(vec![]);
        }
        rig.frame(vec![press(true)]);
        rig.frame(vec![press(false)]);
        rig.frame(vec![press(true)]);
        let reported = rig.double_clicked;
        rig.frame(vec![press(false)]);
        let reported = reported || rig.double_clicked;
        assert!(reported, "the double-click was reported");
        assert_eq!(rig.vim.mode(), Mode::Visual, "the word is selected");
        let sel = rig.vim.selection().expect("a selection");
        assert_eq!((sel.start, sel.end), (Pos::new(0, 6), Pos::new(0, 9)));
        rig.frame(vec![]);
        assert!(!rig.double_clicked, "reported once");
    }

    #[test]
    fn a_double_click_whose_first_click_went_elsewhere_is_a_click() {
        // A click on a project's name opens it; the second click of a
        // double-click there then lands on the text.
        let mut rig = Rig::new("alpha beta gamma\n", true);
        let x = 80.0
            + (8.0 - {
                rig.click(rig.on_first_line(80.0));
                rig.vim.cursor.col as f32
            }) * rig.char_w();
        for _ in 0..40 {
            rig.frame(vec![]);
        }
        let p = rig.on_first_line(x);
        let press = |pressed| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        rig.hidden = true;
        rig.frame(vec![egui::Event::PointerMoved(p)]);
        rig.frame(vec![press(true)]);
        rig.frame(vec![press(false)]);
        rig.hidden = false;
        rig.frame(vec![]);
        rig.frame(vec![press(true)]);
        rig.frame(vec![press(false)]);
        assert!(!rig.double_clicked, "not reported as a double-click");
        assert_ne!(rig.vim.mode(), Mode::Visual, "no word selected");
        assert!(
            (7..=10).contains(&rig.vim.cursor.col),
            "the click put the cursor in \"beta\": column {}",
            rig.vim.cursor.col
        );
    }
}
