//! The History pane, in the PDF's place: the project's versions by day,
//! what each one changed (file by file), and what can be done with it.
//! Recording a version (a commit) starts here too.

use super::*;

/// One file's part of a version's patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileDiff {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    /// Its lines, from `diff --git` on.
    pub body: String,
}

/// The files a patch (as `git show` prints it) changes, in order. What
/// comes before the first file (the summary) is left out.
pub(super) fn split_patch(text: &str) -> Vec<FileDiff> {
    let mut out: Vec<FileDiff> = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            out.push(FileDiff {
                path: diff_path(rest),
                added: 0,
                removed: 0,
                body: String::new(),
            });
        }
        let Some(f) = out.last_mut() else { continue };
        if line.starts_with('+') && !line.starts_with("+++ ") {
            f.added += 1;
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            f.removed += 1;
        }
        f.body.push_str(line);
        f.body.push('\n');
    }
    out
}

/// The new path in `a/x b/y` (quoted when git had to).
fn diff_path(rest: &str) -> String {
    if let Some(i) = rest.rfind(" \"b/") {
        return rest[i + 4..].trim_end_matches('"').to_string();
    }
    match rest.rfind(" b/") {
        Some(i) => rest[i + 3..].to_string(),
        None => rest.to_string(),
    }
}

/// Recorded by OmaTeX on its own, not named by someone (a tag names it;
/// a branch only points at where work is).
fn automatic(c: &Commit) -> bool {
    !c.refs.iter().any(|r| matches!(r, RefName::Tag(_)))
        && (c.subject.starts_with("Auto-commit") || c.subject.starts_with("Snapshot before"))
}

impl Workspace {
    pub(super) fn history_pane(&mut self, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors) {
        egui::Panel::top("hist-tools")
            .frame(
                egui::Frame::new()
                    .fill(c.panel)
                    .inner_margin(egui::Margin::symmetric(8, 6)),
            )
            .show(ui, |ui| self.history_header(ui, sh, c));
        let selected = self.history.selected.clone();
        let commit = selected
            .as_ref()
            .and_then(|h| self.history.commits.iter().find(|x| &x.hash == h).cloned());
        egui::Panel::top("hist-list")
            .resizable(true)
            .default_size(240.0)
            .min_size(90.0)
            .frame(
                egui::Frame::new()
                    .fill(c.deep)
                    .inner_margin(egui::Margin::symmetric(6, 4)),
            )
            .show(ui, |ui| self.history_list(ui, c, selected.as_deref()));
        egui::CentralPanel::no_frame().show(ui, |ui| match commit {
            Some(cm) => self.history_version(ui, sh, c, &cm),
            None => {
                ui.vertical_centered(|ui| {
                    ui.add_space(30.0);
                    ui.label(RichText::new("Select a version to see what changed").color(c.dim));
                    ui.label(
                        RichText::new(
                            "OmaTeX records versions on its own as you work. \
                             Commit now names one.",
                        )
                        .small()
                        .color(c.faint),
                    );
                });
            }
        });
    }

    fn history_header(&mut self, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors) {
        let busy = self.git_busy();
        ui.horizontal(|ui| {
            ui.label(RichText::new("History").strong());
            // The branch, and switching between branches.
            let current = self.history.refs.current.clone();
            let label = format!(
                "🔀 {} ⏷",
                current.clone().unwrap_or_else(|| "no branch".into())
            );
            ui.menu_button(label, |ui| {
                ui.label(RichText::new("Switch to").small().color(c.dim));
                let branches = self.history.refs.branches.clone();
                for b in &branches {
                    let r = ui.add_enabled(!busy, egui::Button::selectable(b.current, &b.name));
                    let r = r.on_hover_text(format!(
                        "{} · {} · {}\nYour work is committed first",
                        b.short,
                        util::ago(b.time),
                        b.subject
                    ));
                    if r.clicked() {
                        if !b.current {
                            let name = b.name.clone();
                            self.start_ref_op(sh, RefKind::Files, move |d| {
                                git::switch_branch(d, &name)
                            });
                        }
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("+ New branch…").clicked() {
                    self.modal = Some(Modal::NewBranch {
                        name: String::new(),
                        start: "HEAD".into(),
                        label: "the current version".into(),
                        switch: true,
                    });
                    ui.close();
                }
                if ui
                    .button("Branches & tags…")
                    .on_hover_text("Merge, rename and delete branches; tags")
                    .clicked()
                {
                    self.git_manager = true;
                    ui.close();
                }
            })
            .response
            .on_hover_text("The branch you are on; switch, or manage branches and tags");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("✖")
                    .on_hover_text("Back to the PDF")
                    .clicked()
                {
                    self.right = RightPane::Pdf;
                }
                if ui.small_button("⟳").on_hover_text("Reload").clicked() {
                    self.load_history();
                }
            });
        });
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let b = egui::Button::new(RichText::new("✔ Commit now…").color(c.on_accent)).fill(c.accent);
            if ui
                .add_enabled(!busy, b)
                .on_hover_text("Record your work as a version with a name you choose")
                .clicked()
            {
                self.modal = Some(Modal::Commit {
                    message: String::new(),
                });
            }
            ui.separator();
            for (named, label, tip) in [
                (false, "All", "Every version, the automatic ones included"),
                (
                    true,
                    "Named",
                    "Versions someone named (commits, merges, tagged ones), without the automatic ones",
                ),
            ] {
                if ui
                    .selectable_label(self.history.named_only == named, label)
                    .on_hover_text(tip)
                    .clicked()
                {
                    self.history.named_only = named;
                }
            }
            let shown = self
                .history
                .commits
                .iter()
                .filter(|cm| !self.history.named_only || !automatic(cm))
                .count();
            ui.label(
                RichText::new(format!(
                    "{shown} version{}",
                    if shown == 1 { "" } else { "s" }
                ))
                .small()
                .color(c.dim),
            );
        });
    }

    fn history_list(&mut self, ui: &mut egui::Ui, c: &Colors, selected: Option<&str>) {
        if self.history.loading.is_some() && self.history.commits.is_empty() {
            ui.add(egui::Spinner::new().color(c.accent));
        }
        if let Some(e) = &self.history.error {
            ui.label(RichText::new(e).color(c.error));
        }
        let named_only = self.history.named_only;
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut last_day = String::new();
                let mut any = false;
                for cm in self
                    .history
                    .commits
                    .iter()
                    .filter(|cm| !named_only || !automatic(cm))
                {
                    any = true;
                    let day = util::local_date(cm.time);
                    if day != last_day {
                        ui.add_space(4.0);
                        ui.label(RichText::new(&day).small().strong().color(c.accent));
                        last_day = day;
                    }
                    let is_sel = selected == Some(cm.hash.as_str());
                    let auto = automatic(cm);
                    let time = chrono::DateTime::from_timestamp(cm.time, 0)
                        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
                        .unwrap_or_default();
                    let font = egui::TextStyle::Button.resolve(ui.style());
                    let base = if is_sel {
                        c.on_accent
                    } else if auto {
                        c.dim
                    } else {
                        c.fg
                    };
                    let mut job = egui::text::LayoutJob::default();
                    let mut add = |t: &str, color: Color32| {
                        job.append(t, 0.0, egui::TextFormat::simple(font.clone(), color));
                    };
                    add(&format!("{time}  "), if is_sel { c.on_accent } else { c.faint });
                    for r in &cm.refs {
                        let (t, color) = match r {
                            RefName::Tag(n) => (format!("🏷 {n}  "), c.warning),
                            RefName::Branch(n) => (format!("🔀 {n}  "), c.success),
                        };
                        add(&t, if is_sel { c.on_accent } else { color });
                    }
                    add(&cm.subject, base);
                    let b = egui::Button::new(job)
                        .fill(if is_sel { c.accent } else { Color32::TRANSPARENT })
                        .stroke(egui::Stroke::NONE)
                        .min_size(egui::vec2(ui.available_width(), 0.0))
                        .wrap_mode(egui::TextWrapMode::Truncate);
                    if ui
                        .add(b)
                        .on_hover_text(format!(
                            "{}\n{} · {} · {}",
                            cm.subject,
                            cm.author,
                            util::local_datetime(cm.time),
                            cm.short
                        ))
                        .clicked()
                    {
                        clicked = Some(cm.hash.clone());
                    }
                }
                if !any && !self.history.commits.is_empty() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "No named versions yet. Commit now… records one; All shows the automatic ones.",
                        )
                        .small()
                        .color(c.dim),
                    );
                }
            });
        if let Some(h) = clicked {
            self.load_patch(h);
        }
    }

    /// The selected version: what it is, what can be done with it, and what
    /// it changed.
    fn history_version(&mut self, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors, cm: &Commit) {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(&cm.subject).strong().color(c.fg)).wrap());
                let mut who = format!(
                    "{} · {} · {}",
                    cm.author,
                    util::local_datetime(cm.time),
                    cm.short
                );
                if let Some((h, None)) = &self.history.signature
                    && *h == cm.hash
                {
                    who.push_str(" · not signed");
                }
                ui.label(RichText::new(who).small().color(c.dim));
                if let Some((h, Some(sig))) = &self.history.signature
                    && *h == cm.hash
                {
                    let color = if sig.is_good() {
                        c.success
                    } else if sig.status == 'B' {
                        c.error
                    } else {
                        c.warning
                    };
                    ui.label(RichText::new(format!("🔏 {}", sig.describe())).small().color(color));
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button("↺ Restore")
                        .on_hover_text("Make the project look like this version again (your current work is kept as a version first)")
                        .clicked()
                    {
                        self.modal = Some(Modal::Restore {
                            hash: cm.hash.clone(),
                            short: cm.short.clone(),
                            when: util::local_datetime(cm.time),
                        });
                    }
                    if ui
                        .button("⬇ Download")
                        .on_hover_text("This version's files as a zip, in Downloads")
                        .clicked()
                    {
                        self.export_version(sh, &cm.hash, &cm.short);
                    }
                    ui.menu_button("⋯", |ui| {
                        if ui
                            .button("🏷 Tag this version…")
                            .on_hover_text("Give this version a name, e.g. \"submitted\"")
                            .clicked()
                        {
                            self.modal = Some(Modal::NewTag {
                                name: String::new(),
                                message: String::new(),
                                target: cm.hash.clone(),
                                label: format!("version {}", cm.short),
                            });
                            ui.close();
                        }
                        if ui
                            .button("🔀 Branch from here…")
                            .on_hover_text("Start a new branch at this version")
                            .clicked()
                        {
                            self.modal = Some(Modal::NewBranch {
                                name: String::new(),
                                start: cm.hash.clone(),
                                label: format!("version {}", cm.short),
                                switch: true,
                            });
                            ui.close();
                        }
                    })
                    .response
                    .on_hover_text("Tag, or start a branch");
                });
            });
        ui.separator();
        let files = match &self.history.patch {
            Some((h, text)) if *h == cm.hash => split_patch(text),
            _ => {
                ui.add(egui::Spinner::new().color(c.accent));
                return;
            }
        };
        if files.is_empty() {
            ui.label(
                RichText::new("  This version changed no files.")
                    .small()
                    .color(c.dim),
            );
            return;
        }
        // The files it changed; one, or all, is shown below.
        if self
            .history
            .file
            .as_ref()
            .is_some_and(|f| !files.iter().any(|d| &d.path == f))
        {
            self.history.file = None;
        }
        let mut pick = None;
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(8, 2))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} file{} changed",
                        files.len(),
                        if files.len() == 1 { "" } else { "s" }
                    ))
                    .small()
                    .color(c.dim),
                );
                egui::ScrollArea::vertical()
                    .id_salt("hist-files")
                    .max_height(110.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if files.len() > 1
                            && ui
                                .selectable_label(self.history.file.is_none(), "All files")
                                .clicked()
                        {
                            pick = Some(None);
                        }
                        for f in &files {
                            let on =
                                self.history.file.as_deref() == Some(&f.path) || files.len() == 1;
                            let font = egui::TextStyle::Button.resolve(ui.style());
                            let mut job = egui::text::LayoutJob::default();
                            job.append(
                                &format!("{}  ", f.path),
                                0.0,
                                egui::TextFormat::simple(font.clone(), c.fg),
                            );
                            job.append(
                                &format!("+{} ", f.added),
                                0.0,
                                egui::TextFormat::simple(font.clone(), c.success),
                            );
                            job.append(
                                &format!("−{}", f.removed),
                                0.0,
                                egui::TextFormat::simple(font, c.error),
                            );
                            if ui.selectable_label(on, job).clicked() {
                                pick = Some(Some(f.path.clone()));
                            }
                        }
                    });
            });
        if let Some(p) = pick {
            self.history.file = p;
        }
        ui.separator();
        let shown: Vec<&FileDiff> = files
            .iter()
            .filter(|f| self.history.file.as_ref().is_none_or(|p| *p == f.path))
            .collect();
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .id_salt("patch")
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let mut budget = 20000usize;
                        for f in shown {
                            if shown_many_header(&files, &self.history.file) {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(&f.path).monospace().strong().color(c.warning),
                                );
                            }
                            for line in f.body.lines() {
                                if budget == 0 {
                                    break;
                                }
                                budget -= 1;
                                if line.starts_with("diff --git")
                                    || line.starts_with("index ")
                                    || line.starts_with("+++ ")
                                    || line.starts_with("--- ")
                                {
                                    continue;
                                }
                                ui.add(egui::Label::new(diff_line(line, c)).extend());
                            }
                        }
                    });
            });
    }
}

/// A header per file when more than one is shown.
fn shown_many_header(files: &[FileDiff], one: &Option<String>) -> bool {
    one.is_none() && files.len() > 1
}

/// A line of a diff, coloured. Removed lines are also struck through and
/// added ones tinted, so diffs read clearly in monochrome themes too.
fn diff_line(line: &str, c: &Colors) -> RichText {
    let rt = RichText::new(line).monospace();
    if line.starts_with('+') {
        rt.color(c.success)
            .background_color(c.success.gamma_multiply(0.14))
    } else if line.starts_with('-') {
        rt.color(c.error)
            .strikethrough()
            .background_color(c.error.gamma_multiply(0.10))
    } else if line.starts_with("@@") {
        rt.color(c.accent)
    } else if line.starts_with(' ') || line.is_empty() {
        rt.color(c.fg)
    } else {
        // "new file mode", "Binary files differ", renames.
        rt.color(c.dim).italics()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_patch_splits_into_its_files() {
        let text = "\
abc123
Ada  Wed Dec 16

    Fix the bound

 main.tex | 2 +-
 refs.bib | 1 +
 2 files changed

diff --git a/main.tex b/main.tex
index 1..2 100644
--- a/main.tex
+++ b/main.tex
@@ -1,2 +1,2 @@
 \\begin{document}
-old
+new
diff --git a/refs.bib b/refs.bib
new file mode 100644
--- /dev/null
+++ b/refs.bib
@@ -0,0 +1 @@
+@book{x}
diff --git \"a/caf\\303\\251.tex\" \"b/caf\\303\\251.tex\"
Binary files differ
";
        let f = split_patch(text);
        assert_eq!(f.len(), 3);
        assert_eq!(
            (f[0].path.as_str(), f[0].added, f[0].removed),
            ("main.tex", 1, 1)
        );
        assert!(f[0].body.starts_with("diff --git a/main.tex"));
        assert!(!f[0].body.contains("2 files changed"));
        assert_eq!(
            (f[1].path.as_str(), f[1].added, f[1].removed),
            ("refs.bib", 1, 0)
        );
        assert_eq!(f[2].path, "caf\\303\\251.tex");
        assert!(split_patch("abc\nno files\n").is_empty());
    }

    #[test]
    fn automatic_versions() {
        let c = |subject: &str, refs: Vec<RefName>| Commit {
            hash: "h".into(),
            short: "h".into(),
            time: 0,
            author: "A".into(),
            subject: subject.into(),
            refs,
        };
        assert!(automatic(&c("Auto-commit: main.tex", vec![])));
        assert!(automatic(&c("Snapshot before restore", vec![])));
        assert!(!automatic(&c("Fix the bound", vec![])));
        // Tagged ones count as named.
        assert!(!automatic(&c(
            "Auto-commit",
            vec![RefName::Tag("v1".into())]
        )));
        // A branch at an automatic one does not.
        assert!(automatic(&c(
            "Auto-commit",
            vec![RefName::Branch("main".into())]
        )));
    }
}
