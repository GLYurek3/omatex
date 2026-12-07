//! Follows the current Omarchy theme, font and text size, live.
//!
//! Omarchy keeps the active theme in `~/.local/state/omarchy/current/theme/`.
//! Its `colors.toml` is the palette every Omarchy app derives its colors
//! from. A background thread polls it (and the font / text-size settings) and
//! hands changes to the UI, which restyles egui without a restart.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
};
use regex::Regex;

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    colors: HashMap<String, Color32>,
    pub light: bool,
}

fn hex(s: &str) -> Option<Color32> {
    let s = s.trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// Same aliases Omarchy's own apps use, so themes that only define the
/// terminal-style `colorN` keys still work.
const ALIASES: &[&[&str]] = &[
    &["background", "bg", "color0"],
    &["foreground", "fg", "color7"],
    &["red", "color1"],
    &["green", "color2"],
    &["yellow", "color3"],
    &["blue", "color4"],
    &["magenta", "color5", "purple"],
    &["cyan", "color6"],
    &["muted", "color8", "dark_foreground"],
    &["selection", "selection_background", "color8", "background"],
    &["orange", "yellow"],
];

impl Palette {
    /// Omarchy's fallback when no theme is installed.
    pub fn fallback() -> Self {
        let mut colors = HashMap::new();
        for (k, v) in [
            ("background", "#121212"),
            ("foreground", "#bebebe"),
            ("accent", "#FFD60A"),
            ("selection", "#333333"),
            ("muted", "#5c5c5c"),
            ("red", "#d35f5f"),
            ("green", "#8ab36b"),
            ("yellow", "#ffc107"),
            ("blue", "#6fa8dc"),
            ("magenta", "#c586c0"),
            ("cyan", "#7fc8c8"),
        ] {
            colors.insert(k.to_string(), hex(v).unwrap());
        }
        Self {
            colors,
            light: false,
        }
    }

    /// Parse a colors.toml: every `key = "#rrggbb"` (quoted or bare, with or
    /// without a trailing comment) plus `mode = "light"|"dark"`.
    pub fn parse(text: &str, dir: Option<&Path>) -> Option<Self> {
        thread_local! {
            static ENTRY: Regex = Regex::new(r#"^\s*([A-Za-z0-9_]+)\s*=\s*(["']?)(#[0-9a-fA-F]{6}|light|dark)(["']?)\s*(#.*)?$"#).unwrap();
        }
        let mut colors = HashMap::new();
        let mut modes = HashMap::new();
        for line in text.lines() {
            ENTRY.with(|re| {
                if let Some(c) = re.captures(line.trim()) {
                    if c[2] != c[4] {
                        return;
                    }
                    let key = c[1].to_string();
                    let val = &c[3];
                    if let Some(col) = hex(val) {
                        colors.insert(key, col);
                    } else {
                        modes.insert(key, val.to_string());
                    }
                }
            });
        }
        if colors.is_empty() {
            return None;
        }
        for names in ALIASES {
            if !colors.contains_key(names[0])
                && let Some(c) = names[1..].iter().find_map(|n| colors.get(*n).copied())
            {
                colors.insert(names[0].to_string(), c);
            }
        }
        let mut mode = modes.get("mode").or(modes.get("theme_type")).cloned();
        if mode.is_none() && dir.is_some_and(|d| d.join("light.mode").exists()) {
            mode = Some("light".into());
        }
        if mode.is_none()
            && let Some(bg) = colors.get("background")
        {
            mode = Some(
                if bg.r() as u32 + bg.g() as u32 + bg.b() as u32 > 382 {
                    "light"
                } else {
                    "dark"
                }
                .into(),
            );
        }
        Some(Self {
            colors,
            light: mode.as_deref() == Some("light"),
        })
    }

    pub fn get(&self, key: &str) -> Color32 {
        if let Some(c) = self.colors.get(key) {
            return *c;
        }
        // Derived fallbacks for keys not every theme defines.
        match key {
            "accent" => self.get("blue"),
            "dark_background" => self
                .get("background")
                .gamma_multiply_u8(if self.light { 240 } else { 200 })
                .to_opaque(),
            "darker_background" => self
                .get("background")
                .gamma_multiply_u8(if self.light { 225 } else { 160 })
                .to_opaque(),
            "lighter_background" => mix(self.get("background"), self.get("foreground"), 0.06),
            "dark_foreground" => self.get("muted"),
            "bright_foreground" => self.get("foreground"),
            _ => self
                .colors
                .get("foreground")
                .copied()
                .unwrap_or(Color32::from_gray(190)),
        }
    }

    pub fn has(&self, key: &str) -> bool {
        self.colors.contains_key(key)
    }

    /// Black or white, whichever reads on `bg` (WCAG relative luminance).
    pub fn on(bg: Color32) -> Color32 {
        let lin = |v: u8| {
            let v = v as f64 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let l = 0.2126 * lin(bg.r()) + 0.7152 * lin(bg.g()) + 0.0722 * lin(bg.b());
        if l > 0.179 {
            Color32::BLACK
        } else {
            Color32::WHITE
        }
    }
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Everything about the desktop look that OmaTeX follows.
#[derive(Clone, Debug, PartialEq)]
pub struct DesktopLook {
    pub theme_name: String,
    pub palette: Palette,
    pub font_family: String,
    pub font_file: Option<(PathBuf, u32)>,
    pub base_size: f32,
    pub rounding: u8,
}

pub fn state_dir() -> PathBuf {
    crate::config::home().join(".local/state/omarchy/current")
}

fn read_palette() -> (String, Palette) {
    let dir = state_dir().join("theme");
    let name = std::fs::read_to_string(state_dir().join("theme.name"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let pal = std::fs::read_to_string(dir.join("colors.toml"))
        .ok()
        .and_then(|t| Palette::parse(&t, Some(&dir)))
        .unwrap_or_else(Palette::fallback);
    (
        if name.is_empty() {
            "Default".into()
        } else {
            pretty_name(&name)
        },
        pal,
    )
}

/// "tokyo-night" → "Tokyo Night".
fn pretty_name(slug: &str) -> String {
    slug.split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The monospace font Omarchy is set to (fontconfig is the source of truth,
/// exactly like `omarchy font current`).
fn read_font() -> (String, Option<(PathBuf, u32)>) {
    let Some(out) = run(
        "fc-match",
        &["monospace", "-f", "%{family}\n%{file}\n%{index}"],
    ) else {
        return ("monospace".into(), None);
    };
    let mut it = out.lines();
    let family = it
        .next()
        .unwrap_or("monospace")
        .split(',')
        .next()
        .unwrap_or("monospace")
        .to_string();
    let file = it.next().map(PathBuf::from).filter(|p| p.is_file());
    let index = it.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    (family, file.map(|f| (f, index)))
}

/// `omarchy display text size` writes `[font] base-size` to shell.toml.
fn read_base_size() -> f32 {
    let parse = |p: PathBuf| -> Option<f32> {
        let text = std::fs::read_to_string(p).ok()?;
        let mut in_font = false;
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                in_font = l == "[font]";
                continue;
            }
            if in_font && let Some(v) = l.strip_prefix("base-size") {
                let v = v.trim_start().strip_prefix('=')?.trim();
                let v = v.split('#').next()?.trim();
                return v.parse::<f32>().ok();
            }
        }
        None
    };
    parse(crate::config::home().join(".config/omarchy/shell.toml"))
        .or_else(|| parse(state_dir().join("theme/shell.toml")))
        .unwrap_or(12.0)
        .clamp(8.0, 24.0)
}

fn read_rounding() -> u8 {
    run("hyprctl", &["-j", "getoption", "decoration:rounding"])
        .and_then(|s| {
            let i = s.find("\"int\":")?;
            s[i + 6..]
                .trim_start()
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u8>()
                .ok()
        })
        .unwrap_or(0)
        .min(16)
}

pub fn read_look() -> DesktopLook {
    let (theme_name, palette) = read_palette();
    let (font_family, font_file) = read_font();
    DesktopLook {
        theme_name,
        palette,
        font_family,
        font_file,
        base_size: read_base_size(),
        rounding: read_rounding(),
    }
}

/// Signature of the files we watch; any change triggers a full re-read.
fn signature() -> Vec<(PathBuf, Option<std::time::SystemTime>, u64)> {
    let paths = [
        state_dir().join("theme/colors.toml"),
        state_dir().join("theme.name"),
        state_dir().join("theme.generation"),
        crate::config::home().join(".config/omarchy/shell.toml"),
        crate::config::home().join(".config/fontconfig/fonts.conf"),
    ];
    paths
        .into_iter()
        .map(|p| {
            let m = std::fs::metadata(&p).ok();
            let (mt, len) = m.map(|m| (m.modified().ok(), m.len())).unwrap_or((None, 0));
            (p, mt, len)
        })
        .collect()
}

/// Spawn the watcher. It sends a new look whenever anything changes.
pub fn watch(ctx: egui::Context) -> Receiver<DesktopLook> {
    let (tx, rx): (Sender<DesktopLook>, Receiver<DesktopLook>) = channel();
    std::thread::Builder::new()
        .name("omarchy-theme".into())
        .spawn(move || {
            let mut last_sig = signature();
            let _ = &last_sig;
            let mut last_look = read_look();
            loop {
                std::thread::sleep(Duration::from_millis(700));
                let sig = signature();
                if sig == last_sig {
                    continue;
                }
                // A theme switch replaces several files; let it settle.
                std::thread::sleep(Duration::from_millis(150));
                last_sig = signature();
                let look = read_look();
                if look != last_look {
                    last_look = look.clone();
                    if tx.send(look).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        })
        .ok();
    rx
}

/// Colors used throughout the UI, derived from the palette.
#[derive(Clone, Debug)]
pub struct Colors {
    pub bg: Color32,
    pub panel: Color32,
    pub deep: Color32,
    pub raised: Color32,
    pub fg: Color32,
    pub bright: Color32,
    pub dim: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub selection: Color32,
    pub border: Color32,
    pub error: Color32,
    pub warning: Color32,
    pub success: Color32,
    // syntax
    pub syn_command: Color32,
    pub syn_section: Color32,
    pub syn_env: Color32,
    pub syn_math: Color32,
    pub syn_comment: Color32,
    pub syn_brace: Color32,
    pub syn_special: Color32,
    pub light: bool,
}

impl Colors {
    pub fn from_palette(p: &Palette) -> Self {
        let bg = p.get("background");
        let fg = p.get("foreground");
        let accent = p.get("accent");
        let muted = p.get("muted");
        let comment = if p.has("dark_foreground") {
            p.get("dark_foreground")
        } else {
            mix(bg, fg, 0.45)
        };
        Self {
            bg,
            panel: if p.has("dark_background") {
                p.get("dark_background")
            } else {
                mix(bg, Color32::BLACK, if p.light { 0.04 } else { 0.18 })
            },
            deep: if p.has("darker_background") {
                p.get("darker_background")
            } else {
                mix(bg, Color32::BLACK, if p.light { 0.08 } else { 0.32 })
            },
            raised: if p.has("lighter_background") {
                p.get("lighter_background")
            } else {
                mix(bg, fg, 0.07)
            },
            fg,
            bright: if p.has("bright_foreground") {
                p.get("bright_foreground")
            } else {
                fg
            },
            dim: mix(bg, fg, 0.62),
            faint: mix(bg, fg, 0.38),
            accent,
            on_accent: Palette::on(accent),
            selection: p.get("selection"),
            border: if p.has("muted") {
                muted
            } else {
                mix(bg, fg, 0.2)
            },
            error: p.get("red"),
            warning: p.get("yellow"),
            success: p.get("green"),
            syn_command: p.get("magenta"),
            syn_section: p.get("blue"),
            syn_env: p.get("yellow"),
            syn_math: p.get("green"),
            syn_comment: comment,
            syn_brace: p.get("cyan"),
            syn_special: p.get("orange"),
            light: p.light,
        }
    }
}

pub fn install_fonts(ctx: &egui::Context, look: &DesktopLook) {
    let mut fonts = FontDefinitions::default();
    if let Some((path, index)) = &look.font_file
        && let Ok(bytes) = std::fs::read(path)
    {
        let mut data = FontData::from_owned(bytes);
        data.index = *index;
        fonts
            .font_data
            .insert("omarchy-mono".into(), std::sync::Arc::new(data));
        // The Omarchy font first everywhere; egui's fonts stay as fallbacks
        // for glyphs (icons, emoji) it lacks.
        for fam in [FontFamily::Monospace, FontFamily::Proportional] {
            fonts
                .families
                .entry(fam)
                .or_default()
                .insert(0, "omarchy-mono".into());
        }
    }
    // Hack covers arrows and box glyphs used by the UI; make it a fallback
    // for regular text too.
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    if !prop.iter().any(|f| f == "Hack") {
        let at = usize::from(prop.first().is_some_and(|f| f == "omarchy-mono"));
        prop.insert(at + 1, "Hack".into());
    }
    ctx.set_fonts(fonts);
}

pub fn apply_style(ctx: &egui::Context, look: &DesktopLook, c: &Colors) {
    let base = look.base_size * 1.1;
    let radius = CornerRadius::same(look.rounding.min(8));
    ctx.global_style_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(base * 0.82)),
            (TextStyle::Body, FontId::proportional(base)),
            (TextStyle::Button, FontId::proportional(base)),
            (TextStyle::Heading, FontId::proportional(base * 1.55)),
            (TextStyle::Monospace, FontId::monospace(base)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        style.spacing.interact_size.y = base + 10.0;
        style.spacing.menu_margin = egui::Margin::same(6);
        // Labels are not text-selectable: clicks pass through to clickable rows.
        style.interaction.selectable_labels = false;

        let v = &mut style.visuals;
        *v = if c.light {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        };
        v.dark_mode = !c.light;
        v.override_text_color = Some(c.fg);
        v.panel_fill = c.bg;
        v.window_fill = c.panel;
        v.window_stroke = Stroke::new(1.0, c.accent);
        v.window_corner_radius = radius;
        v.menu_corner_radius = radius;
        v.window_shadow = egui::Shadow::NONE;
        v.popup_shadow = egui::Shadow::NONE;
        v.faint_bg_color = c.raised;
        v.extreme_bg_color = c.deep;
        v.text_edit_bg_color = Some(c.deep);
        v.hyperlink_color = c.accent;
        v.warn_fg_color = c.warning;
        v.error_fg_color = c.error;
        v.selection.bg_fill = c.selection;
        v.selection.stroke = Stroke::new(1.0, c.accent);
        v.text_cursor.stroke = Stroke::new(2.0, c.accent);

        let w = &mut v.widgets;
        w.noninteractive.bg_fill = c.bg;
        w.noninteractive.weak_bg_fill = c.bg;
        w.noninteractive.bg_stroke = Stroke::new(1.0, c.border);
        w.noninteractive.fg_stroke = Stroke::new(1.0, c.fg);
        w.noninteractive.corner_radius = radius;

        w.inactive.bg_fill = c.raised;
        w.inactive.weak_bg_fill = c.raised;
        w.inactive.bg_stroke = Stroke::new(1.0, c.border);
        w.inactive.fg_stroke = Stroke::new(1.0, c.fg);
        w.inactive.corner_radius = radius;

        w.hovered.bg_fill = mix(c.raised, c.accent, 0.18);
        w.hovered.weak_bg_fill = mix(c.raised, c.accent, 0.18);
        w.hovered.bg_stroke = Stroke::new(1.0, c.accent);
        w.hovered.fg_stroke = Stroke::new(1.5, c.fg);
        w.hovered.corner_radius = radius;
        w.hovered.expansion = 0.0;

        // egui uses the active text color for "strong" text, so it must read on
        // the normal background; pressed widgets get a tinted fill instead.
        w.active.bg_fill = mix(c.raised, c.accent, 0.4);
        w.active.weak_bg_fill = mix(c.raised, c.accent, 0.4);
        w.active.bg_stroke = Stroke::new(1.0, c.accent);
        w.active.fg_stroke = Stroke::new(1.5, c.bright);
        w.active.corner_radius = radius;
        w.active.expansion = 0.0;

        w.open.bg_fill = mix(c.raised, c.accent, 0.25);
        w.open.weak_bg_fill = mix(c.raised, c.accent, 0.25);
        w.open.bg_stroke = Stroke::new(1.0, c.accent);
        w.open.fg_stroke = Stroke::new(1.0, c.fg);
        w.open.corner_radius = radius;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lumon_style_palette() {
        let text = r##"mode = "dark"

accent = "#8bc9eb"
selection = "#243d56"
muted = "#304860"
background = "#16242d" # comment
foreground = '#d6e2ee'
dark_foreground = #4d86b0
bogus = "#12345"
mixed = "#123456'
"##;
        let p = Palette::parse(text, None).unwrap();
        assert!(!p.light);
        assert_eq!(p.get("accent"), Color32::from_rgb(0x8b, 0xc9, 0xeb));
        assert_eq!(p.get("background"), Color32::from_rgb(0x16, 0x24, 0x2d));
        assert_eq!(p.get("foreground"), Color32::from_rgb(0xd6, 0xe2, 0xee));
        assert_eq!(
            p.get("dark_foreground"),
            Color32::from_rgb(0x4d, 0x86, 0xb0)
        );
        assert!(!p.has("bogus"));
        assert!(!p.has("mixed"));
    }

    #[test]
    fn aliases_and_light_detection() {
        let p = Palette::parse(
            "color0 = \"#fafafa\"\ncolor7 = \"#111111\"\ncolor4 = \"#0000ff\"\n",
            None,
        )
        .unwrap();
        assert!(p.light);
        assert_eq!(p.get("background"), Color32::from_rgb(0xfa, 0xfa, 0xfa));
        assert_eq!(p.get("blue"), Color32::from_rgb(0, 0, 255));
        // accent falls back to blue
        assert_eq!(p.get("accent"), Color32::from_rgb(0, 0, 255));
        assert_eq!(
            Palette::on(Color32::from_rgb(0xff, 0xd6, 0x0a)),
            Color32::BLACK
        );
        assert_eq!(
            Palette::on(Color32::from_rgb(0x16, 0x24, 0x2d)),
            Color32::WHITE
        );
    }

    #[test]
    fn real_theme_if_present() {
        let (_, p) = read_palette();
        assert!(p.has("background") || p == Palette::fallback());
    }
}
