//! The merge screen: changes from a change file, and the clashes to settle
//! before they are merged.

use eframe::egui::{self, RichText, Stroke};

use crate::merge3::{Part, Pick};
use crate::share::{ClashKind, Incoming, Plan};
use crate::theme::Colors;
use crate::util;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeAction {
    None,
    Merge,
    Cancel,
}

/// At most this many lines of one side of a clash are shown.
const MAX_LINES: usize = 40;
/// Lines of unchanged text shown around a clash.
const CONTEXT: usize = 3;

pub fn merge_screen(ctx: &egui::Context, c: &Colors, inc: &mut Incoming) -> MergeAction {
    let mut action = MergeAction::None;
    let screen = ctx.content_rect();
    let width = (screen.width() - 80.0).clamp(320.0, 960.0);
    let who = inc.header.sender.clone();
    let (total, done) = inc.count();
    let n = inc.commits.len();
    egui::Modal::new(egui::Id::unique("share-merge")).show(ctx, |ui| {
        ui.set_width(width);
        ui.heading(format!("Changes from {who}"));
        ui.label(
            RichText::new(format!(
                "\"{}\" · sent {} · {n} new version{}",
                inc.header.project,
                util::ago(inc.header.sent),
                if n == 1 { "" } else { "s" }
            ))
            .color(c.dim),
        );
        ui.add_space(6.0);
        let summary = match &inc.plan {
            Plan::UpToDate => "You already have all of these changes.".to_string(),
            Plan::FastForward => format!(
                "Only {who} changed things since you last shared, so their versions are taken as they are."
            ),
            Plan::Merge { .. } if total == 0 => {
                "Their changes and yours are in different places, so they merge on their own.".into()
            }
            Plan::Merge { .. } => format!(
                "You both changed the same lines in {total} place{}. Choose what to keep in each.",
                if total == 1 { "" } else { "s" }
            ),
        };
        ui.label(summary);
        ui.add_space(4.0);
        egui::CollapsingHeader::new(format!("Their versions ({n})"))
            .id_salt("share-versions")
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("share-versions-list")
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for cm in &inc.commits {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&cm.short).monospace().color(c.faint));
                                ui.label(RichText::new(&cm.author).color(c.dim));
                                ui.label(&cm.subject);
                            });
                        }
                    });
            });
        egui::CollapsingHeader::new(format!("Files they changed ({})", inc.files.len()))
            .id_salt("share-files")
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("share-files-list")
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for (s, path) in &inc.files {
                            let (word, col) = match s {
                                'A' => ("added", c.success),
                                'D' => ("deleted", c.error),
                                _ => ("changed", c.dim),
                            };
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(word).small().color(col));
                                ui.label(RichText::new(path).monospace());
                            });
                        }
                    });
            });

        if let Plan::Merge { clashes } = &mut inc.plan
            && total > 0
        {
            ui.separator();
            let max_h = (screen.height() * 0.55).max(200.0);
            egui::ScrollArea::vertical()
                .id_salt("share-clashes")
                .max_height(max_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for clash in clashes.iter_mut() {
                        let (need, _) = clash.count();
                        if need == 0 {
                            continue;
                        }
                        ui.add_space(6.0);
                        match &mut clash.kind {
                            ClashKind::Text(parts) => {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&clash.path).strong().monospace());
                                    if need > 1 {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui.small_button("All theirs").clicked() {
                                                    pick_all(parts, Pick::Theirs);
                                                }
                                                if ui.small_button("All mine").clicked() {
                                                    pick_all(parts, Pick::Mine);
                                                }
                                            },
                                        );
                                    }
                                });
                                text_clashes(ui, c, &who, parts);
                            }
                            ClashKind::Whole { mine, theirs, pick } => {
                                ui.label(RichText::new(&clash.path).strong().monospace());
                                whole_clash(ui, c, &who, mine, theirs, pick);
                            }
                        }
                        ui.separator();
                    }
                });
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let ready = done == total;
            let label = match &inc.plan {
                Plan::FastForward => "Take their changes",
                _ => "Merge",
            };
            let btn = egui::Button::new(RichText::new(label).color(c.on_accent).strong())
                .fill(c.accent);
            let r = ui.add_enabled(ready, btn);
            if r.clicked() {
                action = MergeAction::Merge;
            }
            r.on_disabled_hover_text("Choose what to keep in every place first");
            if ui.button("Cancel").clicked() {
                action = MergeAction::Cancel;
            }
            if total > 0 {
                ui.label(
                    RichText::new(format!("{done} of {total} chosen"))
                        .color(if ready { c.success } else { c.dim }),
                );
            }
        });
        ui.label(
            RichText::new("Nothing changes until you merge. Your own work was saved as a version first.")
                .small()
                .color(c.faint),
        );
    });
    action
}

fn pick_all(parts: &mut [Part], with: Pick) {
    for p in parts {
        if let Part::Clash { pick, .. } = p {
            *pick = Some(with);
        }
    }
}

/// The clashes in one text file, with a little unchanged text around each.
fn text_clashes(ui: &mut egui::Ui, c: &Colors, who: &str, parts: &mut [Part]) {
    let len = parts.len();
    let kinds: Vec<bool> = parts
        .iter()
        .map(|p| matches!(p, Part::Clash { .. }))
        .collect();
    for (i, part) in parts.iter_mut().enumerate() {
        match part {
            Part::Same(text) => {
                let after_clash = i > 0 && kinds[i - 1];
                let before_clash = i + 1 < len && kinds[i + 1];
                context(ui, c, text, after_clash, before_clash);
            }
            Part::Clash { mine, theirs, pick } => {
                ui.columns(2, |cols| {
                    let mine_on = matches!(pick, Some(Pick::Mine | Pick::Both));
                    let theirs_on = matches!(pick, Some(Pick::Theirs | Pick::Both));
                    side_box(&mut cols[0], c, "Yours", mine, mine_on);
                    side_box(&mut cols[1], c, &format!("{who}'s"), theirs, theirs_on);
                });
                ui.horizontal(|ui| {
                    for (p, label) in [
                        (Pick::Mine, "Keep mine"),
                        (Pick::Theirs, "Keep theirs"),
                        (Pick::Both, "Keep both"),
                    ] {
                        let hint = match p {
                            Pick::Both => "Mine first, then theirs",
                            _ => "",
                        };
                        let r = ui.selectable_label(*pick == Some(p), label);
                        let r = if hint.is_empty() {
                            r
                        } else {
                            r.on_hover_text(hint)
                        };
                        if r.clicked() {
                            *pick = Some(p);
                        }
                    }
                });
            }
        }
    }
}

/// Unchanged text next to clashes: its end before one, its start after one.
fn context(ui: &mut egui::Ui, c: &Colors, text: &str, after_clash: bool, before_clash: bool) {
    let lines: Vec<&str> = text.lines().collect();
    let shown: Vec<&str> = match (after_clash, before_clash) {
        (false, false) => return,
        (true, true) if lines.len() <= 2 * CONTEXT + 1 => lines,
        (true, true) => {
            let mut v = lines[..CONTEXT].to_vec();
            v.push("⋯");
            v.extend_from_slice(&lines[lines.len() - CONTEXT..]);
            v
        }
        (true, false) => {
            let mut v: Vec<&str> = lines.iter().take(CONTEXT).copied().collect();
            if lines.len() > CONTEXT {
                v.push("⋯");
            }
            v
        }
        (false, true) => {
            let mut v = Vec::new();
            if lines.len() > CONTEXT {
                v.push("⋯");
            }
            v.extend_from_slice(&lines[lines.len().saturating_sub(CONTEXT)..]);
            v
        }
    };
    ui.label(RichText::new(shown.join("\n")).monospace().color(c.faint));
}

/// One side of a clash; outlined when it is kept.
fn side_box(ui: &mut egui::Ui, c: &Colors, title: &str, text: &str, kept: bool) {
    let stroke = if kept {
        Stroke::new(2.0, c.accent)
    } else {
        Stroke::new(1.0, c.border)
    };
    egui::Frame::new()
        .stroke(stroke)
        .fill(c.deep)
        .inner_margin(egui::Margin::same(6))
        .corner_radius(4.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .small()
                    .color(if kept { c.accent } else { c.dim }),
            );
            if text.is_empty() {
                ui.label(
                    RichText::new("(nothing: these lines were removed)")
                        .italics()
                        .color(c.faint),
                );
                return;
            }
            let lines: Vec<&str> = text.lines().collect();
            let mut shown = lines
                .iter()
                .take(MAX_LINES)
                .copied()
                .collect::<Vec<_>>()
                .join("\n");
            if lines.len() > MAX_LINES {
                shown.push_str(&format!("\n… and {} more lines", lines.len() - MAX_LINES));
            }
            ui.label(RichText::new(shown).monospace().color(c.fg));
        });
}

/// A file kept as a whole: not text, or deleted on one side.
fn whole_clash(
    ui: &mut egui::Ui,
    c: &Colors,
    who: &str,
    mine: &Option<Vec<u8>>,
    theirs: &Option<Vec<u8>>,
    pick: &mut Option<Pick>,
) {
    let (text, mine_label, theirs_label) = match (mine, theirs) {
        (Some(m), Some(t)) => (
            format!(
                "You both changed this file, and it is not text. Yours: {}, {who}'s: {}.",
                size(m.len()),
                size(t.len())
            ),
            "Keep mine",
            "Keep theirs",
        ),
        (Some(_), None) => (
            format!("{who} deleted or renamed this file, and you changed it."),
            "Keep my file",
            "Delete it",
        ),
        (None, Some(_)) => (
            format!("You deleted or renamed this file, and {who} changed it."),
            "Leave it deleted",
            "Keep their file",
        ),
        (None, None) => return,
    };
    ui.label(RichText::new(text).color(c.dim));
    ui.horizontal(|ui| {
        for (p, label) in [(Pick::Mine, mine_label), (Pick::Theirs, theirs_label)] {
            if ui.selectable_label(*pick == Some(p), label).clicked() {
                *pick = Some(p);
            }
        }
    });
}

fn size(n: usize) -> String {
    if n < 1024 {
        format!("{n} bytes")
    } else if n < 1024 * 1024 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(10), "10 bytes");
        assert_eq!(size(2048), "2 KB");
        assert_eq!(size(3 * 1024 * 1024), "3.0 MB");
    }
}
