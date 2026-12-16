//! OmaTeX — an offline, Overleaf-style LaTeX editor for Omarchy.

mod app;
mod collab;
mod compile;
mod config;
mod editor;
mod git;
mod home;
mod import;
mod pdf;
mod project;
mod refs_view;
mod settings_view;
mod share;
mod share_view;
mod bib;
mod chat;
mod library;
mod live;
mod livedoc;
mod merge3;
mod outline;
mod review;
mod spell;
mod templates;
mod theme;
mod util;
mod wordcount;
mod workspace;

use eframe::egui;

const HELP: &str = "OmaTeX — offline LaTeX projects with Vim keys, live PDF and git history.

Usage:
  omatex                 Open the project list
  omatex <project>       Open a project by name or id
  omatex --list          Print all projects
  omatex --help          Show this help
  omatex --version       Show the version

Projects live in ~/.local/share/omatex/projects (override with OMATEX_HOME).";

fn main() -> eframe::Result<()> {
    let mut open = None;
    let args: Vec<String> = std::env::args().skip(1).collect();
    for a in &args {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("omatex {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--list" => {
                match project::Store::open(config::data_dir()) {
                    Ok(store) => {
                        for p in store.list() {
                            let state = if p.meta.trashed {
                                " [trash]"
                            } else if p.meta.archived {
                                " [archived]"
                            } else {
                                ""
                            };
                            let tags = if p.meta.tags.is_empty() {
                                String::new()
                            } else {
                                format!("  #{}", p.meta.tags.join(" #"))
                            };
                            println!("{}  {}{}{}", p.id, p.meta.name, state, tags);
                        }
                    }
                    Err(e) => eprintln!("{e}"),
                }
                return Ok(());
            }
            other if other.starts_with('-') => {
                eprintln!("Unknown option {other}\n\n{HELP}");
                std::process::exit(2);
            }
            other => open = Some(other.to_string()),
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("OmaTeX")
            // Hyprland window class (window rules, the dock, the launcher).
            .with_app_id("omatex")
            .with_inner_size([1400.0, 880.0])
            .with_min_inner_size([760.0, 480.0]),
        // Ctrl+C/X/V arrive as keys; the app turns them back into
        // copy/cut/paste except where the editor wants Ctrl+V (Vim's block
        // selection). See `OmatexApp::raw_input_hook`.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    eframe::run_native(
        "omatex",
        options,
        Box::new(move |cc| Ok(Box::new(app::OmatexApp::new(cc, open)))),
    )
}
