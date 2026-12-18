//! PDF preview: page geometry from `pdfinfo`, pixels from `pdftoppm`
//! (poppler), SyncTeX through the `synctex` tool. Pages are rendered lazily
//! on worker threads at the exact screen resolution.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use eframe::egui::{
    self, Color32, ColorImage, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2,
};

#[derive(Clone, Copy, Debug)]
pub struct PageSize {
    pub w: f32,
    pub h: f32,
}

pub fn page_sizes(pdf: &Path) -> Result<Vec<PageSize>, String> {
    let out = Command::new("pdfinfo")
        .args(["-f", "1", "-l", "100000"])
        .arg(pdf)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!("pdfinfo is not available ({e}). Install poppler: omarchy pkg add poppler")
        })?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut sizes: Vec<PageSize> = Vec::new();
    let mut rots: HashMap<usize, u32> = HashMap::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("Page") else {
            continue;
        };
        let rest = rest.trim_start();
        let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let Ok(n) = num.parse::<usize>() else {
            continue;
        };
        let rest = rest[num.len()..].trim_start();
        if let Some(s) = rest.strip_prefix("size:") {
            let mut it = s.split_whitespace();
            let w = it.next().and_then(|v| v.parse::<f32>().ok());
            let _x = it.next();
            let h = it.next().and_then(|v| v.parse::<f32>().ok());
            if let (Some(w), Some(h)) = (w, h) {
                while sizes.len() < n {
                    sizes.push(PageSize { w, h });
                }
                sizes[n - 1] = PageSize { w, h };
            }
        } else if let Some(r) = rest.strip_prefix("rot:") {
            rots.insert(n, r.trim().parse().unwrap_or(0));
        }
    }
    for (n, r) in rots {
        if (r == 90 || r == 270) && n >= 1 && n <= sizes.len() {
            let s = sizes[n - 1];
            sizes[n - 1] = PageSize { w: s.h, h: s.w };
        }
    }
    if sizes.is_empty() {
        return Err("The PDF has no pages".into());
    }
    Ok(sizes)
}

/// Optional recoloring: paper → theme background, ink → theme foreground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tint {
    pub paper: Color32,
    pub ink: Color32,
}

fn render_page(
    pdf: &Path,
    page: usize,
    dpi: u32,
    tint: Option<Tint>,
) -> Result<ColorImage, String> {
    let out = Command::new("pdftoppm")
        .args([
            "-f",
            &page.to_string(),
            "-l",
            &page.to_string(),
            "-r",
            &dpi.to_string(),
            "-singlefile",
            "-aa",
            "yes",
            "-aaVector",
            "yes",
        ])
        .arg(pdf)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("pdftoppm is not available ({e})"))?;
    if !out.status.success() {
        return Err("pdftoppm failed".into());
    }
    decode_ppm(&out.stdout, tint)
}

/// Decode a binary PPM (P6, maxval 255).
fn decode_ppm(data: &[u8], tint: Option<Tint>) -> Result<ColorImage, String> {
    let mut fields: Vec<usize> = Vec::new();
    let mut i = 0;
    if data.len() < 2 || &data[0..2] != b"P6" {
        return Err("unexpected image format".into());
    }
    i += 2;
    while fields.len() < 3 {
        while i < data.len() && data[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < data.len() && data[i] == b'#' {
            while i < data.len() && data[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        while i < data.len() && data[i].is_ascii_digit() {
            i += 1;
        }
        let n: usize = std::str::from_utf8(&data[start..i])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or("bad header")?;
        fields.push(n);
    }
    i += 1; // single whitespace after maxval
    let (w, h, max) = (fields[0], fields[1], fields[2]);
    if max != 255 || data.len() < i + w * h * 3 {
        return Err("truncated image".into());
    }
    let px = &data[i..i + w * h * 3];
    let pixels: Vec<Color32> = match tint {
        None => px
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
            .collect(),
        Some(t) => px
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| {
                // Luminance decides how much paper vs ink; keep a hint of hue.
                let l =
                    (0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32) / 255.0;
                let sat =
                    (c[0].max(c[1]).max(c[2]) as f32 - c[0].min(c[1]).min(c[2]) as f32) / 255.0;
                let base = crate::theme::mix(t.ink, t.paper, l);
                if sat > 0.15 {
                    crate::theme::mix(base, Color32::from_rgb(c[0], c[1], c[2]), 0.35)
                } else {
                    base
                }
            })
            .collect(),
    };
    Ok(ColorImage::new([w, h], pixels))
}

#[derive(Clone, Debug)]
pub struct SyncTarget {
    pub page: usize,
    /// Box in PDF points from the page's top-left.
    pub rect: Rect,
}

/// Source position → PDF location.
pub fn synctex_forward(pdf: &Path, file: &Path, line: usize, col: usize) -> Option<SyncTarget> {
    let out = Command::new("synctex")
        .arg("view")
        .arg("-i")
        .arg(format!("{}:{}:{}", line, col + 1, file.display()))
        .arg("-o")
        .arg(pdf)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut page = None;
    let (mut h, mut v, mut w, mut hh) = (None, None, None, None);
    for l in text.lines() {
        let Some((k, val)) = l.split_once(':') else {
            continue;
        };
        let f = val.trim().parse::<f32>().ok();
        match k {
            "Page" if page.is_none() => page = val.trim().parse::<usize>().ok(),
            "h" if h.is_none() => h = f,
            "v" if v.is_none() => v = f,
            "W" if w.is_none() => w = f,
            "H" if hh.is_none() => hh = f,
            _ => {}
        }
    }
    let (page, h, v) = (page?, h?, v?);
    let (w, hh) = (w.unwrap_or(10.0).max(4.0), hh.unwrap_or(10.0).max(4.0));
    Some(SyncTarget {
        page,
        rect: Rect::from_min_size(egui::pos2(h, v - hh), egui::vec2(w, hh)),
    })
}

/// PDF location (points from the page's top-left) → (absolute file, line).
pub fn synctex_inverse(pdf: &Path, page: usize, x: f32, y: f32) -> Option<(PathBuf, usize)> {
    let out = Command::new("synctex")
        .arg("edit")
        .arg("-o")
        .arg(format!("{page}:{x:.2}:{y:.2}:{}", pdf.display()))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut input = None;
    let mut line = None;
    for l in text.lines() {
        if let Some(v) = l.strip_prefix("Input:") {
            input.get_or_insert_with(|| PathBuf::from(v.trim()));
        } else if let Some(v) = l.strip_prefix("Line:")
            && line.is_none()
        {
            line = v.trim().parse::<usize>().ok();
        }
    }
    let input = input?;
    // Normalize "/x/./main.tex".
    let norm: PathBuf = input
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect();
    Some((norm, line?.max(1)))
}

struct Job {
    generation: u64,
    pdf: PathBuf,
    page: usize,
    dpi: u32,
    tint: Option<Tint>,
}

struct Done {
    generation: u64,
    page: usize,
    dpi: u32,
    image: Result<ColorImage, String>,
}

struct PageTex {
    dpi: u32,
    tex: TextureHandle,
}

pub enum PdfAction {
    None,
    /// Inverse search: open this file at this line.
    Jump(PathBuf, usize),
}

pub struct PdfViewer {
    pdf: Option<PathBuf>,
    mtime: Option<SystemTime>,
    pub sizes: Vec<PageSize>,
    generation: u64,
    textures: HashMap<usize, PageTex>,
    in_flight: HashSet<(usize, u32)>,
    jobs: Arc<Mutex<Vec<Job>>>,
    job_signal: Sender<()>,
    done_rx: Receiver<Done>,
    /// 1.0 = fit width.
    pub zoom: f32,
    scroll_to: Option<(usize, f32)>,
    highlight: Option<(SyncTarget, Instant)>,
    pub error: Option<String>,
    pub tint: Option<Tint>,
    last_layout: Vec<Rect>,
    last_scale: f32,
    /// Scroll offset as of the last frame, for middle-button panning.
    scroll_off: Vec2,
    /// The middle button went down over the PDF and is still held.
    panning: bool,
    current_page: usize,
    pending_page_restore: Option<(usize, f32)>,
    /// Vim keys (j, k, gg, G...) rather than only the usual ones.
    pub vim: bool,
    /// Nothing (a dialog, Settings) is in front of the PDF.
    pub keys_allowed: bool,
    /// A count typed before a Vim key (`12G`).
    count: Option<usize>,
    /// `g` was typed: `gg` is next.
    pending_g: bool,
}

/// What a key does in the PDF viewer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PdfKey {
    /// Scroll by this many points of screen (x, y).
    Scroll(f32, f32),
    /// Scroll by this many screen heights.
    Screens(f32),
    /// Go to a page (1-based); `usize::MAX` is the last.
    Page(usize),
    /// Move this many pages (negative: back).
    Pages(i64),
    ZoomIn,
    ZoomOut,
    Fit,
    /// Give the keyboard back to the editor.
    Leave,
}

/// One scroll step of the arrow keys and j/k.
const STEP: f32 = 60.0;

impl PdfViewer {
    pub fn new(ctx: &egui::Context) -> Self {
        let jobs: Arc<Mutex<Vec<Job>>> = Arc::new(Mutex::new(Vec::new()));
        let (sig_tx, sig_rx) = channel::<()>();
        let sig_rx = Arc::new(Mutex::new(sig_rx));
        let (done_tx, done_rx) = channel::<Done>();
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(2, 4);
        for i in 0..workers {
            let jobs = jobs.clone();
            let sig_rx = sig_rx.clone();
            let done_tx = done_tx.clone();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name(format!("pdf-render-{i}"))
                .spawn(move || {
                    loop {
                        // Wait for a signal, then drain jobs (newest first).
                        let r = { sig_rx.lock().unwrap().recv() };
                        if r.is_err() {
                            return;
                        }
                        loop {
                            let job = { jobs.lock().unwrap().pop() };
                            let Some(job) = job else { break };
                            let image = render_page(&job.pdf, job.page, job.dpi, job.tint);
                            if done_tx
                                .send(Done {
                                    generation: job.generation,
                                    page: job.page,
                                    dpi: job.dpi,
                                    image,
                                })
                                .is_err()
                            {
                                return;
                            }
                            ctx.request_repaint();
                        }
                    }
                })
                .ok();
        }
        Self {
            pdf: None,
            mtime: None,
            sizes: Vec::new(),
            generation: 0,
            textures: HashMap::new(),
            in_flight: HashSet::new(),
            jobs,
            job_signal: sig_tx,
            done_rx,
            zoom: 1.0,
            scroll_to: None,
            highlight: None,
            error: None,
            tint: None,
            last_layout: Vec::new(),
            last_scale: 1.0,
            scroll_off: Vec2::ZERO,
            panning: false,
            current_page: 1,
            pending_page_restore: None,
            vim: true,
            keys_allowed: true,
            count: None,
            pending_g: false,
        }
    }

    pub fn has_pdf(&self) -> bool {
        self.pdf.is_some() && !self.sizes.is_empty()
    }

    pub fn page_count(&self) -> usize {
        self.sizes.len()
    }

    pub fn current_page(&self) -> usize {
        self.current_page
    }

    /// Load (or reload, if it changed on disk) a PDF. Keeps the scroll position.
    pub fn load(&mut self, path: &Path) {
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if self.pdf.as_deref() == Some(path) && self.mtime == mtime && mtime.is_some() {
            return;
        }
        match page_sizes(path) {
            Ok(sizes) => {
                if self.has_pdf() {
                    // Remember where we were to restore after relayout.
                    self.pending_page_restore = Some((self.current_page, 0.0));
                }
                self.sizes = sizes;
                self.pdf = Some(path.to_path_buf());
                self.mtime = mtime;
                self.error = None;
                self.invalidate();
            }
            Err(e) => {
                self.error = Some(e);
            }
        }
    }

    pub fn clear(&mut self) {
        self.pdf = None;
        self.sizes.clear();
        self.invalidate();
    }

    pub fn set_tint(&mut self, tint: Option<Tint>) {
        if self.tint != tint {
            self.tint = tint;
            self.invalidate();
        }
    }

    fn invalidate(&mut self) {
        self.generation += 1;
        self.in_flight.clear();
        self.jobs.lock().unwrap().clear();
        // Old textures stay visible (stretched) until replacements arrive;
        // mark them stale by setting dpi 0.
        for t in self.textures.values_mut() {
            t.dpi = 0;
        }
        self.textures.retain(|p, _| *p <= self.sizes.len());
    }

    pub fn path(&self) -> Option<&Path> {
        self.pdf.as_deref()
    }

    pub fn show_target(&mut self, t: SyncTarget) {
        self.scroll_to = Some((t.page, t.rect.min.y));
        self.highlight = Some((t, Instant::now()));
    }

    pub fn zoom_in(&mut self) {
        self.zoom = (self.zoom * 1.15).min(5.0);
    }
    pub fn zoom_out(&mut self) {
        self.zoom = (self.zoom / 1.15).max(0.25);
    }

    /// Turn this frame's key events into PDF actions.
    pub fn keys(&mut self, events: &[egui::Event]) -> Vec<PdfKey> {
        use egui::Key as K;
        let mut out = Vec::new();
        for ev in events {
            match ev {
                egui::Event::Text(t) if self.vim => {
                    for ch in t.chars() {
                        if let Some(d) = ch.to_digit(10)
                            && (d > 0 || self.count.is_some())
                        {
                            let n = self.count.unwrap_or(0).saturating_mul(10);
                            self.count = Some(n.saturating_add(d as usize).min(1_000_000));
                            self.pending_g = false;
                            continue;
                        }
                        let count = self.count.take();
                        let n = count.unwrap_or(1) as f32;
                        if ch == 'g' && !self.pending_g {
                            self.pending_g = true;
                            self.count = count;
                            continue;
                        }
                        let gg = std::mem::take(&mut self.pending_g) && ch == 'g';
                        out.extend(match ch {
                            _ if gg => Some(PdfKey::Page(count.unwrap_or(1))),
                            'G' => Some(PdfKey::Page(count.unwrap_or(usize::MAX))),
                            'j' => Some(PdfKey::Scroll(0.0, STEP * n)),
                            'k' => Some(PdfKey::Scroll(0.0, -STEP * n)),
                            'h' => Some(PdfKey::Scroll(-STEP * n, 0.0)),
                            'l' => Some(PdfKey::Scroll(STEP * n, 0.0)),
                            'J' => Some(PdfKey::Pages(n as i64)),
                            'K' => Some(PdfKey::Pages(-(n as i64))),
                            '+' => Some(PdfKey::ZoomIn),
                            '-' => Some(PdfKey::ZoomOut),
                            '=' => Some(PdfKey::Fit),
                            _ => None,
                        });
                    }
                }
                egui::Event::Text(t) => {
                    for ch in t.chars() {
                        out.extend(match ch {
                            '+' => Some(PdfKey::ZoomIn),
                            '-' => Some(PdfKey::ZoomOut),
                            '=' => Some(PdfKey::Fit),
                            _ => None,
                        });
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
                        K::D if ctrl && self.vim => Some(PdfKey::Screens(0.5)),
                        K::U if ctrl && self.vim => Some(PdfKey::Screens(-0.5)),
                        K::F if ctrl && self.vim => Some(PdfKey::Screens(0.9)),
                        K::B if ctrl && self.vim => Some(PdfKey::Screens(-0.9)),
                        K::E if ctrl && self.vim => Some(PdfKey::Scroll(0.0, STEP)),
                        K::Y if ctrl && self.vim => Some(PdfKey::Scroll(0.0, -STEP)),
                        _ if ctrl => None,
                        // Space comes as a key: its text would also come
                        // with Shift.
                        K::Space if modifiers.shift => Some(PdfKey::Screens(-0.9)),
                        K::Space => Some(PdfKey::Screens(0.9)),
                        K::ArrowDown => Some(PdfKey::Scroll(0.0, STEP)),
                        K::ArrowUp => Some(PdfKey::Scroll(0.0, -STEP)),
                        K::ArrowLeft => Some(PdfKey::Scroll(-STEP, 0.0)),
                        K::ArrowRight => Some(PdfKey::Scroll(STEP, 0.0)),
                        K::PageDown => Some(PdfKey::Screens(0.9)),
                        K::PageUp => Some(PdfKey::Screens(-0.9)),
                        K::Home => Some(PdfKey::Page(1)),
                        K::End => Some(PdfKey::Page(usize::MAX)),
                        K::Escape => Some(PdfKey::Leave),
                        _ => None,
                    };
                    if k.is_some() || *key == K::Escape {
                        self.count = None;
                        self.pending_g = false;
                    }
                    out.extend(k);
                }
                _ => {}
            }
        }
        out
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(done) = self.done_rx.try_recv() {
            self.in_flight.remove(&(done.page, done.dpi));
            if done.generation != self.generation {
                continue;
            }
            match done.image {
                Ok(img) => {
                    let tex = ctx.load_texture(
                        format!("pdf-page-{}", done.page),
                        img,
                        TextureOptions::LINEAR,
                    );
                    self.textures
                        .insert(done.page, PageTex { dpi: done.dpi, tex });
                }
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn request(&mut self, page: usize, dpi: u32) {
        if self.in_flight.contains(&(page, dpi)) {
            return;
        }
        let Some(pdf) = self.pdf.clone() else { return };
        self.in_flight.insert((page, dpi));
        self.jobs.lock().unwrap().push(Job {
            generation: self.generation,
            pdf,
            page,
            dpi,
            tint: self.tint,
        });
        let _ = self.job_signal.send(());
    }

    /// `standalone`: no editor beside it, so the PDF has the keyboard
    /// whenever no text field does.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        page_bg: Color32,
        accent: Color32,
        standalone: bool,
    ) -> PdfAction {
        self.receive(ui.ctx());
        let mut action = PdfAction::None;
        if !self.has_pdf() {
            return action;
        }
        let avail = ui.available_size();
        let gap = 12.0;
        let max_w = self.sizes.iter().map(|s| s.w).fold(1.0, f32::max);
        // points → screen pixels (logical)
        let fit = ((avail.x - 2.0 * gap - 14.0) / max_w).max(0.05);
        let scale = fit * self.zoom;
        let ppp = ui.ctx().pixels_per_point();

        // Ctrl+scroll zooms the PDF.
        let hovered = ui.rect_contains_pointer(ui.max_rect());
        if hovered {
            let (zoom_delta, ctrl) = ui.input(|i| (i.zoom_delta(), i.modifiers.command));
            if ctrl && (zoom_delta - 1.0).abs() > 1e-3 {
                self.zoom = (self.zoom * zoom_delta).clamp(0.25, 5.0);
            }
        }

        // Layout
        let mut layout = Vec::with_capacity(self.sizes.len());
        let mut y = gap;
        let mut content_w: f32 = 0.0;
        for s in &self.sizes {
            let w = s.w * scale;
            let h = s.h * scale;
            layout.push(Rect::from_min_size(egui::pos2(0.0, y), egui::vec2(w, h)));
            y += h + gap;
            content_w = content_w.max(w);
        }
        let content = egui::vec2((content_w + 2.0 * gap).max(avail.x), y);

        // Keep the same page in view when the scale changes.
        let mut scroll_offset: Option<f32> = None;
        if (scale - self.last_scale).abs() > 1e-4
            && !self.last_layout.is_empty()
            && let Some(old) = self.last_layout.get(self.current_page.saturating_sub(1))
        {
            let _ = old;
            if let Some(r) = layout.get(self.current_page.saturating_sub(1)) {
                scroll_offset = Some(r.min.y - gap);
            }
        }
        if let Some((page, _)) = self.pending_page_restore.take() {
            let page = page.min(layout.len()).max(1);
            scroll_offset = Some(layout[page - 1].min.y - gap);
        }
        if let Some((page, y_pt)) = self.scroll_to.take()
            && let Some(r) = layout.get(page.saturating_sub(1))
        {
            scroll_offset = Some((r.min.y + y_pt * scale - avail.y * 0.3).max(0.0));
        }

        // ---- keys. Clicking the PDF gives it the keyboard; clicking the
        // editor or pressing Esc gives it back.
        let key_id = egui::Id::unique("pdf-keys");
        let pane = ui.max_rect();
        ui.interact(pane, key_id, Sense::focusable_noninteractive());
        // egui drops the focus of a widget that does not sense clicks when
        // a click ends, so it is asked for again on the release. Not for a
        // click on something above the PDF (a menu, the Show in PDF arrow).
        let press = ui.input(|i| {
            (i.pointer.any_pressed() || i.pointer.any_released())
                .then(|| i.pointer.interact_pos())
                .flatten()
        });
        let pressed_here = press.is_some_and(|p| {
            pane.contains(p) && ui.ctx().layer_id_at(p).is_none_or(|l| l == ui.layer_id())
        });
        if pressed_here && self.keys_allowed {
            ui.memory_mut(|m| m.request_focus(key_id));
        }
        let focused = ui.memory(|m| m.has_focus(key_id));
        let nobody = ui.memory(|m| m.focused().is_none());
        let has_keys = self.keys_allowed && (focused || (standalone && nobody));
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    key_id,
                    egui::EventFilter {
                        tab: false,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
        }
        let mut key_scroll: Option<Vec2> = None;
        if has_keys {
            let events = ui.input(|i| i.events.clone());
            let max = (content - avail).max(Vec2::ZERO);
            let page_top = |p: usize| layout[p.clamp(1, layout.len()) - 1].min.y - gap;
            for k in self.keys(&events) {
                let base = key_scroll.unwrap_or(self.scroll_off);
                let to = match k {
                    PdfKey::Scroll(dx, dy) => base + egui::vec2(dx, dy),
                    PdfKey::Screens(f) => base + egui::vec2(0.0, f * avail.y),
                    PdfKey::Page(p) => egui::vec2(base.x, page_top(p.min(layout.len()))),
                    PdfKey::Pages(d) => {
                        let p = (self.current_page as i64 + d).clamp(1, layout.len() as i64);
                        egui::vec2(base.x, page_top(p as usize))
                    }
                    PdfKey::ZoomIn | PdfKey::ZoomOut | PdfKey::Fit => {
                        match k {
                            PdfKey::ZoomIn => self.zoom_in(),
                            PdfKey::ZoomOut => self.zoom_out(),
                            _ => self.zoom = 1.0,
                        }
                        continue;
                    }
                    PdfKey::Leave => {
                        if focused {
                            ui.memory_mut(|m| m.surrender_focus(key_id));
                        }
                        continue;
                    }
                };
                key_scroll = Some(to.clamp(Vec2::ZERO, max));
            }
            if key_scroll.is_some() {
                ui.ctx().request_repaint();
            }
        }

        // Middle-button drag pans the pages (like a hand tool).
        let (mid_pressed, mid_down, delta) = ui.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Middle),
                i.pointer.middle_down(),
                i.pointer.delta(),
            )
        });
        if hovered && mid_pressed {
            self.panning = true;
        }
        if !mid_down {
            self.panning = false;
        }
        let mut pan_to: Option<Vec2> = None;
        if self.panning {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if delta != Vec2::ZERO {
                let max = (content - avail).max(Vec2::ZERO);
                pan_to = Some((self.scroll_off - delta).clamp(Vec2::ZERO, max));
            }
        }

        let mut sa = egui::ScrollArea::both()
            .id_salt("pdf-scroll")
            .auto_shrink([false, false]);
        if let Some(off) = scroll_offset {
            sa = sa.vertical_scroll_offset(off);
        } else if let Some(off) = key_scroll.or(pan_to) {
            sa = sa.scroll_offset(off);
        }
        let tint_bg = self.tint.map(|t| t.paper);
        let out = sa.show_viewport(ui, |ui, viewport| {
            ui.set_min_size(content);
            let origin = ui.min_rect().min;
            let x_off = ((content.x - content_w) / 2.0).max(gap);
            let painter = ui.painter().clone();
            let mut best_vis = (0.0f32, self.current_page);
            let want_dpi = ((scale * 72.0 * ppp).round() as u32).clamp(20, 600);
            let mut keep: HashSet<usize> = HashSet::new();
            for (i, r) in layout.iter().enumerate() {
                let page = i + 1;
                let local = r.translate(egui::vec2(x_off, 0.0));
                // Visible fraction (for current page tracking).
                let inter = local.intersect(viewport);
                if inter.is_positive() {
                    let vis = inter.height();
                    if vis > best_vis.0 {
                        best_vis = (vis, page);
                    }
                }
                // Render a margin of one screen above and below.
                let near = local
                    .expand2(egui::vec2(0.0, viewport.height()))
                    .intersects(viewport);
                if !near {
                    continue;
                }
                keep.insert(page);
                let screen = local.translate(origin.to_vec2());
                painter.rect_filled(screen, 0.0, tint_bg.unwrap_or(page_bg));
                match self.textures.get(&page) {
                    Some(t) => {
                        painter.image(
                            t.tex.id(),
                            screen,
                            Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                        if t.dpi != want_dpi {
                            self.request(page, want_dpi);
                        }
                    }
                    None => self.request(page, want_dpi),
                }
                // Page interaction: double-click → inverse search.
                let resp = ui.interact(
                    screen,
                    ui.scope_id().with(("pdf-page", page)),
                    Sense::click(),
                );
                if resp.double_clicked()
                    && let (Some(pos), Some(pdf)) = (resp.interact_pointer_pos(), self.pdf.clone())
                {
                    let pt = (pos - screen.min) / scale;
                    if let Some((file, line)) = synctex_inverse(&pdf, page, pt.x, pt.y) {
                        action = PdfAction::Jump(file, line);
                    }
                }
                if !self.panning {
                    resp.on_hover_text_at_pointer(
                        "Double-click to jump to the source · middle-drag to pan",
                    );
                }
                if let Some((t, at)) = &self.highlight
                    && t.page == page
                {
                    let age = at.elapsed().as_secs_f32();
                    if age < 2.5 {
                        let alpha = (1.0f32 - age / 2.5).clamp(0.0, 1.0);
                        let hr = Rect::from_min_size(
                            screen.min + t.rect.min.to_vec2() * scale,
                            t.rect.size() * scale,
                        )
                        .expand(3.0);
                        painter.rect_filled(hr, 2.0, accent.gamma_multiply(0.25 * alpha));
                        painter.rect_stroke(
                            hr,
                            2.0,
                            egui::Stroke::new(1.5, accent.gamma_multiply(alpha)),
                            egui::StrokeKind::Outside,
                        );
                        ui.ctx().request_repaint();
                    }
                }
            }
            self.current_page = best_vis.1;
            // Free textures far from view.
            self.textures.retain(|p, _| keep.contains(p));
        });
        // Beside the editor, a thin line shows the PDF has the keyboard.
        if focused && !standalone {
            ui.painter().rect_stroke(
                pane.shrink(1.0),
                0.0,
                egui::Stroke::new(1.0, accent.gamma_multiply(0.6)),
                egui::StrokeKind::Inside,
            );
        }
        self.scroll_off = out.state.clamped_offset();
        self.last_layout = layout;
        self.last_scale = scale;
        let _ = Vec2::ZERO;
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Vec<egui::Event> {
        t.chars()
            .map(|c| egui::Event::Text(c.to_string()))
            .collect()
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn vim_keys_in_the_pdf() {
        let ctx = egui::Context::default();
        let mut v = PdfViewer::new(&ctx);
        assert_eq!(v.keys(&text("j")), [PdfKey::Scroll(0.0, STEP)]);
        assert_eq!(v.keys(&text("3k")), [PdfKey::Scroll(0.0, -3.0 * STEP)]);
        assert_eq!(
            v.keys(&text("hl")),
            [PdfKey::Scroll(-STEP, 0.0), PdfKey::Scroll(STEP, 0.0)]
        );
        assert_eq!(v.keys(&text("gg")), [PdfKey::Page(1)]);
        assert_eq!(v.keys(&text("G")), [PdfKey::Page(usize::MAX)]);
        // A count across frames: 1, 2, then G.
        assert!(v.keys(&text("1")).is_empty());
        assert!(v.keys(&text("2")).is_empty());
        assert_eq!(v.keys(&text("G")), [PdfKey::Page(12)]);
        assert_eq!(v.keys(&text("7gg")), [PdfKey::Page(7)]);
        assert_eq!(v.keys(&text("2J")), [PdfKey::Pages(2)]);
        assert_eq!(v.keys(&text("K")), [PdfKey::Pages(-1)]);
        assert_eq!(
            v.keys(&text("+-=")),
            [PdfKey::ZoomIn, PdfKey::ZoomOut, PdfKey::Fit]
        );
        // 0 alone is not a count.
        assert!(v.keys(&text("0")).is_empty());
        assert_eq!(v.keys(&text("j")), [PdfKey::Scroll(0.0, STEP)]);
        let ctrl = egui::Modifiers::CTRL;
        assert_eq!(v.keys(&[key(egui::Key::D, ctrl)]), [PdfKey::Screens(0.5)]);
        assert_eq!(v.keys(&[key(egui::Key::U, ctrl)]), [PdfKey::Screens(-0.5)]);
        // Space pages down, Shift+Space up, even with its text along.
        let shift = egui::Modifiers::SHIFT;
        let space = |m| vec![key(egui::Key::Space, m), egui::Event::Text(" ".into())];
        assert_eq!(v.keys(&space(Default::default())), [PdfKey::Screens(0.9)]);
        assert_eq!(v.keys(&space(shift)), [PdfKey::Screens(-0.9)]);
        // Esc gives the keys back and drops a count.
        assert!(v.keys(&text("5")).is_empty());
        assert_eq!(
            v.keys(&[key(egui::Key::Escape, Default::default())]),
            [PdfKey::Leave]
        );
        assert_eq!(v.keys(&text("G")), [PdfKey::Page(usize::MAX)]);
    }

    #[test]
    fn without_vim_the_pdf_uses_the_usual_keys() {
        let ctx = egui::Context::default();
        let mut v = PdfViewer::new(&ctx);
        v.vim = false;
        assert!(v.keys(&text("jkG3gg")).is_empty());
        let none = egui::Modifiers::default();
        assert_eq!(
            v.keys(&[key(egui::Key::ArrowDown, none)]),
            [PdfKey::Scroll(0.0, STEP)]
        );
        assert_eq!(
            v.keys(&[key(egui::Key::PageUp, none)]),
            [PdfKey::Screens(-0.9)]
        );
        assert_eq!(v.keys(&[key(egui::Key::Home, none)]), [PdfKey::Page(1)]);
        assert_eq!(
            v.keys(&[key(egui::Key::End, none)]),
            [PdfKey::Page(usize::MAX)]
        );
        assert_eq!(v.keys(&text("+-")), [PdfKey::ZoomIn, PdfKey::ZoomOut]);
        // Ctrl+D is not Vim's half page here.
        assert!(
            v.keys(&[key(egui::Key::D, egui::Modifiers::CTRL)])
                .is_empty()
        );
    }

    #[test]
    fn ppm_decode() {
        let mut data = b"P6\n2 1\n255\n".to_vec();
        data.extend_from_slice(&[255, 0, 0, 0, 0, 255]);
        let img = decode_ppm(&data, None).unwrap();
        assert_eq!(img.resolution(), [2, 1]);
        assert_eq!(img.pixels()[0], Color32::from_rgb(255, 0, 0));
        let t = Tint {
            paper: Color32::from_rgb(10, 20, 30),
            ink: Color32::from_rgb(200, 210, 220),
        };
        let mut white = b"P6 1 1 255 ".to_vec();
        white.extend_from_slice(&[255, 255, 255]);
        assert_eq!(decode_ppm(&white, Some(t)).unwrap().pixels()[0], t.paper);
    }

    #[test]
    fn real_pdf_roundtrip() {
        if Command::new("pdftoppm").arg("-v").output().is_err()
            || Command::new("latexmk").arg("-v").output().is_err()
        {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("files");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("main.tex"), "\\documentclass{article}\n\\begin{document}\nHello\n\n\\newpage\nWorld\n\\end{document}\n").unwrap();
        let r = crate::compile::run_blocking(
            &src,
            &d.path().join("build"),
            "main.tex",
            crate::config::Engine::Pdflatex,
            None,
        );
        let pdf = r.pdf.unwrap();
        let sizes = page_sizes(&pdf).unwrap();
        assert_eq!(sizes.len(), 2);
        assert!((sizes[0].w - 612.0).abs() < 1.0 || (sizes[0].w - 595.3).abs() < 1.0);
        let img = render_page(&pdf, 2, 30, None).unwrap();
        assert!(img.resolution()[0] > 100);
        let fwd = synctex_forward(&pdf, &src.join("main.tex"), 6, 0).expect("synctex forward");
        assert_eq!(fwd.page, 2);
        let (file, line) = synctex_inverse(&pdf, 2, fwd.rect.center().x, fwd.rect.center().y)
            .expect("synctex inverse");
        assert!(file.ends_with("main.tex"));
        assert_eq!(line, 6);
    }
}
