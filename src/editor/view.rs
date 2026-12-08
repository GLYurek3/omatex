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
    last_cursor: Pos,
    last_version: u64,
    pending_scroll_to: Option<ScrollTo>,
    request_focus: bool,
    dragging_scrollbar: bool,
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
}

pub struct EditorOutput {
    pub effects: Vec<Effect>,
    pub edited: bool,
    pub focused: bool,
}

impl EditorView {
    pub fn new(id: Id) -> Self {
        Self {
            id,
            wrap: None,
            hl: None,
            scroll_y: 0.0,
            last_cursor: Pos::default(),
            last_version: 0,
            pending_scroll_to: None,
            request_focus: true,
            dragging_scrollbar: false,
            view_rows: 40,
            marks: Default::default(),
            menu_top: 0,
            menu_rect: None,
            menu_press: false,
            menu_scroll: 0.0,
            menu_press_item: None,
        }
    }

    pub fn focus(&mut self) {
        self.request_focus = true;
    }

    /// Reset scroll for a newly opened buffer, centering the cursor.
    pub fn reset(&mut self) {
        self.scroll_y = 0.0;
        self.wrap = None;
        self.hl = None;
        self.pending_scroll_to = Some(ScrollTo::Center);
        self.last_version = 0;
    }

    pub fn center_cursor(&mut self) {
        self.pending_scroll_to = Some(ScrollTo::Center);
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
                        Mode::Visual | Mode::VisualLine => {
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
                            if modifiers.shift && ch.eq_ignore_ascii_case(&'v') {
                                // Ctrl+Shift+V: paste from the clipboard.
                                if let Some(t) = read_clipboard() {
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
        for l in 0..buf.line_count() {
            row_prefix.push(rows);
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
        };
        let rect = ui.available_rect_before_wrap();
        let resp = ui.interact(rect, self.id, Sense::click_and_drag());
        ui.allocate_rect(rect, Sense::hover());
        // Clicking a toolbar button or the PDF clears focus; when no other
        // widget (a text field) holds it, the keyboard belongs to the editor.
        let nobody = ui.memory(|m| m.focused().is_none());
        if resp.clicked() || resp.drag_started() || (active && (self.request_focus || nobody)) {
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
            let keys = Self::translate(&events, vim.mode());
            if !keys.is_empty() {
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
                .cursor_from_pos(egui::vec2(p.x - text_x0, row_h * 0.5))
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
        if resp.drag_started() && on_scrollbar {
            self.dragging_scrollbar = true;
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.dragging_scrollbar = false;
        }
        let content_h = total_rows as f32 * row_h;
        let max_scroll = (content_h - rect.height() * 0.5).max(0.0);
        if self.dragging_scrollbar {
            if let Some(p) = pointer {
                let frac = ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
                self.scroll_y = (frac * content_h - rect.height() * 0.5).clamp(0.0, max_scroll);
            }
        } else if !self.menu_press
            && let Some(p) =
                pointer.filter(|p| text_area(rect, scrollbar_w).contains(*p) || resp.dragged())
        {
            if resp.double_clicked() {
                let pos = pos_at(self, ui, buf, p);
                vim.select_word_at(buf, pos);
            } else if resp.clicked() || resp.drag_started() {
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
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            if dy != 0.0 && !ui.input(|i| i.modifiers.command) {
                self.scroll_y -= dy;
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
        let first_row = (self.scroll_y / row_h).floor() as usize;
        let top_line = self.line_of_row(first_row).0;
        vim.set_viewport(top_line, view_rows, if vim.opts.wrap { cols } else { 0 });

        // ---------------- paint
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, c.bg);
        let gutter =
            Rect::from_min_max(rect.min, egui::pos2(rect.left() + gutter_w, rect.bottom()));
        painter.rect_filled(gutter, 0.0, c.panel);

        let sel = vim.selection();
        let mode = vim.mode();
        let search_re = vim.highlight_regex();
        let last_row = (first_row + view_rows + 2).min(total_rows);
        let cursor_line = vim.cursor.line;
        // Where the cursor was drawn (left edge, row top), for the menu.
        let mut cursor_xy: Option<(f32, f32)> = None;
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

            // Search matches
            if let Some(re) = &search_re {
                let text = buf.line_string(line);
                for m in re.find_iter(&text) {
                    let a = text[..m.start()].chars().count();
                    let b = text[..m.end()].chars().count().max(a + 1);
                    let (a2, b2) = (a.max(s), b.min(e));
                    if a2 < b2 || (a2 == b2 && a == b && a >= s && a < e.max(s + 1)) {
                        let x0 = text_x0 + Self::x_of(&galley, a2 - s);
                        let x1 = (text_x0 + Self::x_of(&galley, (b2 - s).min(e - s)))
                            .max(x0 + char_w * 0.5);
                        painter.rect_filled(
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
                let (a, b) = if sel.linewise {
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
                if a < b || (a == b && a == s && buf.line_len(line) == 0) {
                    let x0 = text_x0 + Self::x_of(&galley, a.saturating_sub(s).min(e - s));
                    let x_end = text_x0 + Self::x_of(&galley, b.saturating_sub(s).min(e - s));
                    // Past-the-end selects the line break: show one cell.
                    let x1 = if b > e { x_end + char_w } else { x_end };
                    painter.rect_filled(
                        Rect::from_min_max(
                            egui::pos2(x0, y),
                            egui::pos2(x1.max(x0 + 2.0), y + row_h),
                        ),
                        0.0,
                        c.selection,
                    );
                }
            }

            painter.galley(egui::pos2(text_x0, gy), galley.clone(), c.fg);

            // Cursor
            let cur = vim.cursor;
            let on_this_row =
                cur.line == line && cur.col >= s && (cur.col < e || (is_last_seg && cur.col >= e));
            if on_this_row && mode != Mode::Command {
                let idx = cur.col - s;
                let x = text_x0 + Self::x_of(&galley, idx.min(e - s));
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
                    painter.rect_stroke(
                        Rect::from_min_size(egui::pos2(x, y + 1.0), egui::vec2(w, row_h - 2.0)),
                        0.0,
                        Stroke::new(1.0, c.faint),
                        egui::StrokeKind::Inside,
                    );
                } else if blink_on {
                    match mode {
                        Mode::Insert => {
                            painter.rect_filled(
                                Rect::from_min_size(
                                    egui::pos2(x - 1.0, y + 1.0),
                                    egui::vec2(2.0, row_h - 2.0),
                                ),
                                0.0,
                                c.accent,
                            );
                        }
                        Mode::Replace => {
                            painter.rect_filled(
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
                            painter.rect_filled(r, 0.0, c.accent);
                            if let Some(ch) = ch.filter(|ch| !ch.is_whitespace())
                                && !pending
                            {
                                painter.text(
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
            let _ = row_rect;
            row += 1;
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
        self.menu_rect = None;
        if let (Some(menu), Some((cx, cy))) = (vim.completion(), cursor_xy)
            && focused
            && active
        {
            let menu = menu.clone();
            self.completion_menu(ui, buf, vim, &menu, c, &font, rect, (cx, cy), row_h, char_w);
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
        if menu.selected < self.menu_top {
            self.menu_top = menu.selected;
        } else if menu.selected >= self.menu_top + shown {
            self.menu_top = menu.selected + 1 - shown;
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
        let footer = n > shown;
        let footer_text = format!("{} of {n}  ·  Tab next  ·  Enter accept", menu.selected + 1);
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
            if pressed && inside {
                pressed_item = Some(i);
            }
            let released_here = released && inside && self.menu_press_item == Some(i);
            let selected = i == menu.selected;
            if selected {
                painter.rect_filled(r, 3.0, c.accent);
            } else if resp.hovered() {
                painter.rect_filled(r, 3.0, c.raised);
            }
            if resp.clicked() || released_here {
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

fn text_area(rect: Rect, scrollbar_w: f32) -> Rect {
    Rect::from_min_max(
        rect.min,
        egui::pos2(rect.right() - scrollbar_w, rect.bottom()),
    )
}

/// Read the system clipboard through wl-clipboard (Omarchy runs Wayland).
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
        assert_eq!(rig.vim.completion().unwrap().selected, 1);
        assert_eq!(rig.view.scroll_y, scroll_before);
        assert_eq!(rig.vim.cursor.line, 3);
    }
}
