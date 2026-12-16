//! Locations on disk and user settings.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Root of all OmaTeX data. `OMATEX_HOME` overrides it (used by tests).
pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("OMATEX_HOME") {
        return PathBuf::from(p);
    }
    dirs::data_dir()
        .unwrap_or_else(|| home().join(".local/share"))
        .join("omatex")
}

pub fn config_file() -> PathBuf {
    if let Some(p) = std::env::var_os("OMATEX_HOME") {
        return PathBuf::from(p).join("config.toml");
    }
    dirs::config_dir()
        .unwrap_or_else(|| home().join(".config"))
        .join("omatex")
        .join("config.toml")
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// Where "Download" puts files, like a browser does.
pub fn downloads_dir() -> PathBuf {
    // A sandboxed instance (OMATEX_HOME) keeps its downloads inside it too.
    if let Some(h) = std::env::var_os("OMATEX_HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(h).join("Downloads");
    }
    dirs::download_dir().unwrap_or_else(|| home().join("Downloads"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Pdflatex,
    Xelatex,
    Lualatex,
}

impl Engine {
    pub const ALL: [Engine; 3] = [Engine::Pdflatex, Engine::Xelatex, Engine::Lualatex];

    pub fn label(self) -> &'static str {
        match self {
            Engine::Pdflatex => "pdfLaTeX",
            Engine::Xelatex => "XeLaTeX",
            Engine::Lualatex => "LuaLaTeX",
        }
    }

    pub fn latexmk_flag(self) -> &'static str {
        match self {
            Engine::Pdflatex => "-pdf",
            Engine::Xelatex => "-pdfxe",
            Engine::Lualatex => "-pdflua",
        }
    }

    pub fn binary(self) -> &'static str {
        match self {
            Engine::Pdflatex => "pdflatex",
            Engine::Xelatex => "xelatex",
            Engine::Lualatex => "lualatex",
        }
    }
}

/// How a project's editor and PDF are arranged (as in Overleaf's Layout menu).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    /// Editor and PDF side by side.
    #[default]
    Split,
    EditorOnly,
    PdfOnly,
    /// The editor fills this window; the PDF has a window of its own.
    PdfWindow,
}

impl Layout {
    pub const ALL: [Layout; 4] = [
        Layout::Split,
        Layout::EditorOnly,
        Layout::PdfOnly,
        Layout::PdfWindow,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Layout::Split => "Split view",
            Layout::EditorOnly => "Editor only",
            Layout::PdfOnly => "PDF only",
            Layout::PdfWindow => "PDF in a separate window",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Layout::Split => "Editor and PDF side by side",
            Layout::EditorOnly => "Hide the PDF; the editor gets the full width",
            Layout::PdfOnly => "Hide the file tree and editor; the PDF gets the full width",
            Layout::PdfWindow => {
                "Open the PDF in its own window, e.g. for a second monitor.\nClosing that window brings the PDF back to the split view."
            }
        }
    }

    /// The `:layout` argument.
    pub fn short(self) -> &'static str {
        match self {
            Layout::Split => "split",
            Layout::EditorOnly => "editor",
            Layout::PdfOnly => "pdf",
            Layout::PdfWindow => "window",
        }
    }

    /// The other one-pane layout: Editor only and PDF only swap with one
    /// click. The two-pane layouts have nothing to swap with.
    pub fn swap(self) -> Option<Layout> {
        match self {
            Layout::EditorOnly => Some(Layout::PdfOnly),
            Layout::PdfOnly => Some(Layout::EditorOnly),
            Layout::Split | Layout::PdfWindow => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Seconds between automatic git commits while a project is open.
    pub autocommit_secs: u64,
    pub autocommit: bool,
    /// Compile automatically shortly after you stop typing.
    pub auto_compile: bool,
    pub editor_font_size: f32,
    pub relative_number: bool,
    pub wrap: bool,
    pub shiftwidth: usize,
    /// Typing past `text_width` columns breaks the line, taking the word
    /// being typed along.
    pub hard_wrap: bool,
    pub text_width: usize,
    /// The unnamed register is the system clipboard.
    pub clipboard_unnamedplus: bool,
    /// Recolor the PDF with the Omarchy theme (paper → background, ink → foreground).
    pub pdf_theme_colors: bool,
    pub default_engine: Engine,
    /// Format the open TeX file when saving with `:w` or Ctrl+S.
    pub format_on_save: bool,
    /// Typing ( [ { also inserts the closing bracket.
    pub autopairs: bool,
    /// Tab completes commands, environments, labels, citations and files.
    pub tab_complete: bool,
    /// Completions pop up by themselves while typing.
    pub complete_while_typing: bool,
    /// Show the document's word count, headers and math in the status line.
    pub show_word_count: bool,
    /// Editor/PDF arrangement in a project.
    pub layout: Layout,
    /// Underline misspelled words in TeX files.
    pub spell_check: bool,
    /// Hunspell dictionary code, e.g. `en_US`.
    pub spell_dict: String,
    /// Sign commits and tags with GPG.
    pub sign_commits: bool,
    /// The GPG key to sign with; empty uses git's `user.signingkey`.
    pub signing_key: String,
    /// Opening a project returns to the file and cursor position it was
    /// left at...
    pub restore_position: bool,
    /// ...unless it was last open this many days ago or more.
    pub restore_position_days: u32,
    /// The reference manager may look references up online by DOI, arXiv
    /// ID or ISBN.
    pub online_lookup: bool,
    /// The command the reference manager cites with: `cite`, `citep`,
    /// `parencite`...
    pub cite_command: String,
    /// `\cite{` also offers references from the library, copying the one
    /// chosen into the project.
    pub cite_from_library: bool,
    /// Vim key bindings: in the editor (modes), the project list and the
    /// PDF viewer. Off, they all use the usual keys.
    pub vim_mode: bool,
    /// Tab after a macro's trigger expands it.
    pub tab_macros: bool,
    /// The file outline under the file tree is open.
    pub outline_open: bool,
    /// The name others see in live sessions; empty uses git's name.
    pub your_name: String,
    /// Which relay live sessions use.
    pub relay: RelayChoice,
    /// The address of the user's own relay ([`RelayChoice::Own`]).
    pub relay_url: String,
    /// Chosen tag colors: a theme color name (`blue`, `accent`, ...) or
    /// `#rrggbb`. Tags not listed get an automatic color.
    pub tag_colors: std::collections::BTreeMap<String, String>,
    /// Tab macros: `fra` → `\frac{$1}{$2}`... (after the tables above, as
    /// TOML wants).
    pub macros: Vec<crate::editor::snippet::TabMacro>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            autocommit_secs: 60,
            autocommit: true,
            auto_compile: true,
            editor_font_size: 15.0,
            relative_number: true,
            wrap: true,
            shiftwidth: 2,
            hard_wrap: false,
            text_width: 80,
            clipboard_unnamedplus: true,
            pdf_theme_colors: false,
            default_engine: Engine::Pdflatex,
            format_on_save: false,
            autopairs: true,
            tab_complete: true,
            complete_while_typing: true,
            show_word_count: false,
            layout: Layout::Split,
            spell_check: true,
            spell_dict: "en_US".to_string(),
            sign_commits: false,
            signing_key: String::new(),
            restore_position: true,
            restore_position_days: 90,
            online_lookup: true,
            cite_command: "cite".to_string(),
            cite_from_library: true,
            vim_mode: true,
            tab_macros: true,
            outline_open: true,
            your_name: String::new(),
            relay: RelayChoice::Public,
            relay_url: String::new(),
            tag_colors: Default::default(),
            macros: crate::editor::snippet::defaults(),
        }
    }
}

/// Which relay live sessions use, when two computers cannot reach each
/// other directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RelayChoice {
    /// iroh's free public relays.
    #[default]
    Public,
    /// A relay the user runs.
    Own,
    /// None: only the same network.
    Off,
}

impl RelayChoice {
    pub const ALL: [RelayChoice; 3] = [RelayChoice::Public, RelayChoice::Own, RelayChoice::Off];

    pub fn label(self) -> &'static str {
        match self {
            RelayChoice::Public => "iroh's public relays",
            RelayChoice::Own => "My own relay",
            RelayChoice::Off => "None (same network only)",
        }
    }
}

impl Settings {
    /// The relay live sessions use.
    pub fn relay(&self) -> crate::collab::Relay {
        match self.relay {
            RelayChoice::Public => crate::collab::Relay::Public,
            RelayChoice::Own => crate::collab::Relay::Custom(self.relay_url.trim().to_string()),
            RelayChoice::Off => crate::collab::Relay::Off,
        }
    }

    /// The name others see: the setting, else git's `user.name`, else the
    /// login name.
    pub fn display_name(&self) -> String {
        let n = self.your_name.trim();
        if !n.is_empty() {
            return n.to_string();
        }
        crate::git::user_name()
            .or_else(|| std::env::var("USER").ok())
            .unwrap_or_else(|| "Someone".into())
    }

    /// How git commits and tags are signed.
    pub fn signing(&self) -> crate::git::Signing {
        crate::git::Signing {
            enabled: self.sign_commits,
            key: self.signing_key.trim().to_string(),
            gnupg_home: None,
        }
    }

    pub fn load() -> Self {
        std::fs::read_to_string(config_file())
            .ok()
            .and_then(|s| toml::from_str::<Settings>(&s).ok())
            .map(|mut s| {
                s.autocommit_secs = s.autocommit_secs.clamp(10, 24 * 3600);
                s.editor_font_size = s.editor_font_size.clamp(8.0, 40.0);
                s.shiftwidth = s.shiftwidth.clamp(1, 16);
                s.text_width = s.text_width.clamp(20, 200);
                if s.cite_command.is_empty()
                    || !s.cite_command.chars().all(|c| c.is_ascii_alphabetic())
                {
                    s.cite_command = "cite".to_string();
                }
                s
            })
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = config_file();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::util::write_atomic(&path, text.as_bytes())
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn layout_is_saved_and_old_configs_default_to_split() {
        for l in Layout::ALL {
            let s = Settings {
                layout: l,
                ..Settings::default()
            };
            let text = toml::to_string_pretty(&s).unwrap();
            assert_eq!(
                toml::from_str::<Settings>(&text).unwrap().layout,
                l,
                "{text}"
            );
        }
        let old: Settings = toml::from_str("autocommit = true\n").unwrap();
        assert_eq!(old.layout, Layout::Split);
        let s = Settings {
            layout: Layout::PdfWindow,
            ..Settings::default()
        };
        assert!(
            toml::to_string(&s)
                .unwrap()
                .contains("layout = \"pdf-window\"")
        );
        // The :layout names are distinct.
        let mut names: Vec<_> = Layout::ALL.iter().map(|l| l.short()).collect();
        names.dedup();
        assert_eq!(names.len(), 4);
    }

    #[test]
    fn collaboration_settings_are_saved_and_default_to_public_relays() {
        let old: Settings = toml::from_str("autocommit = true\n").unwrap();
        assert_eq!(old.relay, RelayChoice::Public);
        assert_eq!(old.relay(), crate::collab::Relay::Public);
        for r in RelayChoice::ALL {
            let s = Settings {
                relay: r,
                relay_url: "https://relay.example.org".into(),
                your_name: "Ada".into(),
                ..Settings::default()
            };
            let text = toml::to_string_pretty(&s).unwrap();
            let back: Settings = toml::from_str(&text).unwrap();
            assert_eq!(back.relay, r, "{text}");
            assert_eq!(back.display_name(), "Ada");
        }
        let s = Settings {
            relay: RelayChoice::Own,
            relay_url: " https://r.example.org ".into(),
            ..Settings::default()
        };
        assert_eq!(
            s.relay(),
            crate::collab::Relay::Custom("https://r.example.org".into())
        );
        assert!(!Settings::default().display_name().is_empty());
    }

    #[test]
    fn only_the_one_pane_layouts_swap() {
        assert_eq!(Layout::EditorOnly.swap(), Some(Layout::PdfOnly));
        assert_eq!(Layout::PdfOnly.swap(), Some(Layout::EditorOnly));
        assert_eq!(Layout::Split.swap(), None);
        assert_eq!(Layout::PdfWindow.swap(), None);
    }
}

#[cfg(test)]
mod tag_color_tests {
    use super::*;

    #[test]
    fn tag_colors_are_saved_and_old_configs_have_none() {
        let mut s = Settings::default();
        s.tag_colors.insert("thesis".into(), "#eb9b8b".into());
        s.tag_colors.insert("two words".into(), "blue".into());
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.tag_colors, s.tag_colors, "{text}");
        // Other settings survive next to the table.
        assert_eq!(back.spell_dict, s.spell_dict);
        let old: Settings = toml::from_str("autocommit = true\n").unwrap();
        assert!(old.tag_colors.is_empty());
    }
}

#[cfg(test)]
mod macro_tests {
    use super::*;
    use crate::editor::snippet::TabMacro;

    #[test]
    fn macros_are_saved_and_old_configs_get_the_defaults() {
        let mut s = Settings::default();
        s.tag_colors.insert("thesis".into(), "blue".into());
        s.macros = vec![
            TabMacro::new("fra", "\\frac{$1}{$2}"),
            TabMacro::new("dm", "\\[\n\t$1 \"quoted\" 'x'\n\\]"),
        ];
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.macros, s.macros, "{text}");
        assert_eq!(back.tag_colors, s.tag_colors);
        // Deleting them all is kept.
        s.macros.clear();
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert!(back.macros.is_empty());
        // Configs from before macros start with the defaults, turned on.
        let old: Settings = toml::from_str("autocommit = true\n").unwrap();
        assert_eq!(old.macros, crate::editor::snippet::defaults());
        assert!(old.tab_macros);
    }

    #[test]
    fn vim_mode_is_saved_and_on_for_old_configs() {
        let mut s = Settings::default();
        assert!(s.vim_mode);
        s.vim_mode = false;
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert!(!back.vim_mode);
        // Before the setting, the editor always had Vim keys.
        let old: Settings = toml::from_str("autocommit = true\n").unwrap();
        assert!(old.vim_mode);
    }
}
