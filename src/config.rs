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
            clipboard_unnamedplus: true,
            pdf_theme_colors: false,
            default_engine: Engine::Pdflatex,
            format_on_save: false,
            autopairs: true,
            tab_complete: true,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read_to_string(config_file())
            .ok()
            .and_then(|s| toml::from_str::<Settings>(&s).ok())
            .map(|mut s| {
                s.autocommit_secs = s.autocommit_secs.clamp(10, 24 * 3600);
                s.editor_font_size = s.editor_font_size.clamp(8.0, 40.0);
                s.shiftwidth = s.shiftwidth.clamp(1, 16);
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
