//! Import a project from a `.zip` file (for example one downloaded from
//! Overleaf, or made by OmaTeX's own "Download source").
//!
//! The archive is treated as untrusted:
//! - entries that would land outside the project (absolute paths, `..`) are
//!   skipped, as are symlinks, `.git` folders and macOS/Windows clutter;
//! - the number of files and the unpacked size are capped, and sizes are
//!   checked against the bytes actually unpacked, not the archive's claims;
//! - a failed import leaves nothing behind.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::config::Engine;
use crate::project::{Project, Store};

/// At most this many files in one project.
const MAX_FILES: usize = 20_000;
/// At most this many bytes unpacked, in total.
const MAX_TOTAL: u64 = 2 * 1024 * 1024 * 1024;

/// What an import produced.
#[derive(Debug)]
pub struct Imported {
    pub project: Project,
    /// Files written into the project.
    pub files: usize,
    /// Entries that were left out (unsafe paths, links, `.git`, clutter).
    pub skipped: usize,
}

struct Entry {
    index: usize,
    rel: PathBuf,
    dir: bool,
}

/// Turn an archive entry name into a safe relative path, or `None` if it
/// must be skipped.
fn entry_path(name: &str) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    if name.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            // A Windows drive ("C:") or anything else with a colon.
            p if p.contains(':') || p.contains('\0') => return None,
            p => out.push(p),
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Archive clutter that does not belong in a project.
fn is_junk(rel: &Path) -> bool {
    rel.components().any(|c| {
        let s = c.as_os_str();
        s == ".git" || s == "__MACOSX"
    }) || rel
        .file_name()
        .is_some_and(|n| n == ".DS_Store" || n == "Thumbs.db" || n == "desktop.ini")
}

/// If every entry sits inside one top-level folder (as when a folder was
/// zipped), drop that folder.
fn strip_common_folder(entries: &mut Vec<Entry>) {
    loop {
        let files: Vec<&Entry> = entries.iter().filter(|e| !e.dir).collect();
        let Some(first) = files.first() else { return };
        let Some(top) = first.rel.components().next().map(|c| c.as_os_str().to_owned()) else {
            return;
        };
        let shared = files.iter().all(|e| {
            e.rel.components().count() > 1
                && e.rel.components().next().map(|c| c.as_os_str()) == Some(top.as_os_str())
        });
        if !shared {
            return;
        }
        entries.retain_mut(|e| match e.rel.strip_prefix(&top) {
            Ok(r) if !r.as_os_str().is_empty() => {
                e.rel = r.to_path_buf();
                true
            }
            _ => false,
        });
    }
}

/// Whether the text has a `\documentclass` outside a comment.
fn has_documentclass(text: &str) -> bool {
    text.lines()
        .any(|l| l.trim_start().starts_with("\\documentclass"))
}

/// Pick the main file: a `.tex` with `\documentclass`, preferring `main.tex`,
/// then the shallowest, then one with `\begin{document}`, then by name.
pub(crate) fn pick_main(root: &Path, tex: &[PathBuf]) -> Option<PathBuf> {
    // Sort key: no \documentclass, not main.tex, depth, no document body, name.
    type Key = (bool, bool, usize, bool, String);
    let mut best: Option<(Key, PathBuf)> = None;
    for rel in tex {
        let text = std::fs::read(root.join(rel))
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let key = (
            !has_documentclass(&text),
            rel != Path::new("main.tex"),
            rel.components().count(),
            !text.contains("\\begin{document}"),
            rel.to_string_lossy().to_lowercase(),
        );
        if best.as_ref().is_none_or(|(k, _)| key < *k) {
            best = Some((key, rel.clone()));
        }
    }
    best.map(|(_, p)| p)
}

/// The engine a main file asks for: a `% !TEX program = …` line wins; a
/// Unicode font package means XeLaTeX; otherwise `default`.
pub(crate) fn detect_engine(text: &str, default: Engine) -> Engine {
    for line in text.lines().take(50) {
        let l = line.trim().to_lowercase();
        let Some(rest) = l.strip_prefix('%') else { continue };
        let rest = rest.trim_start().trim_start_matches('!').trim_start();
        let Some(rest) = rest.strip_prefix("tex") else { continue };
        let rest = rest.trim_start();
        let Some(rest) = rest
            .strip_prefix("ts-program")
            .or_else(|| rest.strip_prefix("program"))
        else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix('=') else { continue };
        match value.trim() {
            "xelatex" => return Engine::Xelatex,
            "lualatex" => return Engine::Lualatex,
            "pdflatex" => return Engine::Pdflatex,
            _ => {}
        }
    }
    let uses = |pkg: &str| {
        text.lines()
            .map(|l| l.split('%').next().unwrap_or(""))
            .any(|l| l.contains("\\usepackage") && l.contains(pkg))
    };
    if uses("fontspec") || uses("unicode-math") || uses("polyglossia") {
        Engine::Xelatex
    } else {
        default
    }
}

/// A project name from the zip's file name.
fn name_from(zip: &Path) -> String {
    let stem = zip
        .file_stem()
        .map(|s| s.to_string_lossy().trim().to_string())
        .unwrap_or_default();
    if stem.is_empty() {
        "Imported Project".into()
    } else {
        stem
    }
}

impl Store {
    /// Create a new project from the files in a `.zip`.
    pub fn import_zip(&self, zip_path: &Path, default_engine: Engine) -> Result<Imported, String> {
        self.import_zip_limited(zip_path, default_engine, MAX_TOTAL)
    }

    fn import_zip_limited(
        &self,
        zip_path: &Path,
        default_engine: Engine,
        max_total: u64,
    ) -> Result<Imported, String> {
        let file = std::fs::File::open(zip_path)
            .map_err(|e| format!("Cannot open {}: {e}", zip_path.display()))?;
        let mut zip = zip::ZipArchive::new(file)
            .map_err(|_| format!("{} is not a valid .zip file", display_name(zip_path)))?;

        // Pass 1: decide what to unpack, without reading any data.
        let mut entries = Vec::new();
        let mut skipped = 0;
        for i in 0..zip.len() {
            let f = zip.by_index_raw(i).map_err(|e| e.to_string())?;
            let rel = entry_path(f.name()).filter(|_| f.enclosed_name().is_some());
            let link = f.is_symlink()
                || f.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000);
            match rel {
                Some(rel) if !link && !is_junk(&rel) => entries.push(Entry {
                    index: i,
                    rel,
                    dir: f.is_dir(),
                }),
                _ => skipped += 1,
            }
            if f.encrypted() {
                return Err("This zip is password-protected; OmaTeX cannot open it".into());
            }
        }
        strip_common_folder(&mut entries);
        let file_count = entries.iter().filter(|e| !e.dir).count();
        if file_count > MAX_FILES {
            return Err(format!(
                "This zip has {file_count} files; the limit for a project is {MAX_FILES}"
            ));
        }
        let is_tex = |p: &Path| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("tex"));
        if !entries.iter().any(|e| !e.dir && is_tex(&e.rel)) {
            return Err(format!(
                "{} has no .tex files, so it does not look like a LaTeX project",
                display_name(zip_path)
            ));
        }

        // Pass 2: unpack into a fresh project; remove it again on failure.
        let mut p = self.new_project_dir(&name_from(zip_path), "main.tex", default_engine)?;
        let result = (|| -> Result<usize, String> {
            let root = p.files_dir();
            let mut total: u64 = 0;
            let mut written = 0;
            let mut tex = Vec::new();
            for e in &entries {
                let dst = root.join(&e.rel);
                if e.dir {
                    std::fs::create_dir_all(&dst).map_err(|err| err.to_string())?;
                    continue;
                }
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
                }
                // A file and a folder with the same name: keep the first.
                if dst.is_dir() {
                    continue;
                }
                let mut f = zip.by_index(e.index).map_err(|err| {
                    format!("Cannot unpack {}: {err}", e.rel.display())
                })?;
                let mut out = std::fs::File::create(&dst)
                    .map_err(|err| format!("Cannot write {}: {err}", e.rel.display()))?;
                // Stream to disk, stopping one byte past the size limit.
                let n = std::io::copy(&mut (&mut f).take(max_total - total + 1), &mut out)
                    .map_err(|err| format!("Cannot unpack {}: {err}", e.rel.display()))?;
                total += n;
                if total > max_total {
                    return Err(format!(
                        "This zip unpacks to more than {} MB",
                        max_total / (1024 * 1024)
                    ));
                }
                if is_tex(&e.rel) {
                    tex.push(e.rel.clone());
                }
                written += 1;
            }
            let main = pick_main(&root, &tex).ok_or("No .tex files were unpacked")?;
            let text = std::fs::read(root.join(&main))
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            p.meta.main_file = main.to_string_lossy().replace('\\', "/");
            p.meta.engine = detect_engine(&text, default_engine);
            p.save_meta()?;
            self.finish_new(&p, &format!("Import {}", display_name(zip_path)))?;
            Ok(written)
        })();
        match result {
            Ok(files) => Ok(Imported {
                project: p,
                files,
                skipped,
            }),
            Err(e) => {
                let _ = self.delete_forever(&p);
                Err(e)
            }
        }
    }
}

fn display_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("data")).unwrap();
        (d, s)
    }

    /// Build a zip from (name, contents); a name ending in `/` is a folder.
    fn make_zip(dir: &Path, file: &str, entries: &[(&str, &str)]) -> PathBuf {
        let path = dir.join(file);
        let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (name, body) in entries {
            if name.ends_with('/') {
                z.add_directory(*name, o).unwrap();
            } else {
                z.start_file(*name, o).unwrap();
                z.write_all(body.as_bytes()).unwrap();
            }
        }
        z.finish().unwrap();
        path
    }

    const DOC: &str = "\\documentclass{article}\n\\begin{document}\nHi\n\\end{document}\n";

    #[test]
    fn imports_overleaf_style_zip() {
        let (d, s) = store();
        let z = make_zip(
            d.path(),
            "My Thesis.zip",
            &[
                ("thesis.tex", DOC),
                ("chapters/", ""),
                ("chapters/intro.tex", "\\chapter{Intro}"),
                ("figures/plot.tex", "\\documentclass{standalone}\n\\begin{document}x\\end{document}"),
                ("refs.bib", "@book{a,title={A}}"),
            ],
        );
        let r = s.import_zip(&z, Engine::Pdflatex).unwrap();
        let p = &r.project;
        assert_eq!(p.meta.name, "My Thesis");
        assert_eq!(p.meta.main_file, "thesis.tex");
        assert_eq!(p.meta.engine, Engine::Pdflatex);
        assert_eq!(r.files, 4);
        assert_eq!(r.skipped, 0);
        let f = p.files_dir();
        assert_eq!(std::fs::read_to_string(f.join("thesis.tex")).unwrap(), DOC);
        assert!(f.join("chapters/intro.tex").is_file());
        assert!(f.join("refs.bib").is_file());
        assert!(f.join(".gitignore").is_file());
        assert_eq!(crate::git::log(&f, 5).unwrap().len(), 1);
        assert!(s.list().iter().any(|q| q.id == p.id));
    }

    #[test]
    fn strips_wrapping_folder_and_clutter() {
        let (d, s) = store();
        let z = make_zip(
            d.path(),
            "paper.zip",
            &[
                ("paper/", ""),
                ("paper/main.tex", DOC),
                ("paper/other.tex", DOC),
                ("paper/.git/config", "[core]"),
                ("paper/.DS_Store", "x"),
                ("__MACOSX/paper/._main.tex", "x"),
            ],
        );
        let r = s.import_zip(&z, Engine::Pdflatex).unwrap();
        let f = r.project.files_dir();
        assert_eq!(r.project.meta.main_file, "main.tex");
        assert!(f.join("main.tex").is_file());
        assert!(f.join("other.tex").is_file());
        assert!(!f.join("paper").exists());
        assert!(!f.join(".DS_Store").exists());
        assert!(!f.join("__MACOSX").exists());
        // The project's own repository, not the archive's.
        assert!(f.join(".git/HEAD").is_file());
        assert_ne!(std::fs::read_to_string(f.join(".git/config")).unwrap(), "[core]");
        assert_eq!(crate::git::log(&f, 5).unwrap().len(), 1);
        assert_eq!(r.skipped, 3);
    }

    #[test]
    fn round_trips_own_download() {
        let (d, s) = store();
        let orig = s.create("Report", "builtin-report").unwrap();
        let z = d.path().join("Report.zip");
        crate::project::zip_project(&orig, &z).unwrap();
        let r = s.import_zip(&z, Engine::Pdflatex).unwrap();
        assert_eq!(r.project.meta.main_file, orig.meta.main_file);
        for e in walkdir::WalkDir::new(orig.files_dir()).min_depth(1) {
            let e = e.unwrap();
            let rel = e.path().strip_prefix(orig.files_dir()).unwrap();
            if crate::util::is_git_path(rel) || !e.file_type().is_file() {
                continue;
            }
            assert_eq!(
                std::fs::read(e.path()).unwrap(),
                std::fs::read(r.project.files_dir().join(rel)).unwrap(),
                "{}",
                rel.display()
            );
        }
    }

    #[test]
    fn refuses_escaping_paths() {
        let (d, s) = store();
        let z = make_zip(
            d.path(),
            "evil.zip",
            &[
                ("main.tex", DOC),
                ("../outside.tex", "x"),
                ("/etc/evil.tex", "x"),
                ("a/../../outside2.tex", "x"),
                ("C:\\evil.tex", "x"),
            ],
        );
        let r = s.import_zip(&z, Engine::Pdflatex).unwrap();
        assert_eq!(r.files, 1);
        assert_eq!(r.skipped, 4);
        assert!(!d.path().join("outside.tex").exists());
        assert!(!d.path().join("data/projects/outside.tex").exists());
        assert!(!d.path().join("outside2.tex").exists());
        let names: Vec<_> = walkdir::WalkDir::new(r.project.files_dir())
            .min_depth(1)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| !crate::util::is_git_path(e.path().strip_prefix(r.project.files_dir()).unwrap()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}"); // main.tex and .gitignore
    }

    #[test]
    fn stops_at_the_unpacked_size_limit() {
        let (d, s) = store();
        // 3 MB of zeros compresses to a few KB: a small zip bomb.
        let big = "\0".repeat(3 * 1024 * 1024);
        let z = make_zip(d.path(), "bomb.zip", &[("main.tex", DOC), ("pad.bin", &big)]);
        let err = s.import_zip_limited(&z, Engine::Pdflatex, 2 * 1024 * 1024).unwrap_err();
        assert!(err.contains("more than 2 MB"), "{err}");
        assert!(s.list().is_empty());
        assert_eq!(std::fs::read_dir(d.path().join("data/projects")).unwrap().count(), 0);
        // Under the limit it goes through.
        assert!(s.import_zip_limited(&z, Engine::Pdflatex, 4 * 1024 * 1024).is_ok());
    }

    #[test]
    fn skips_symlinks() {
        let (d, s) = store();
        let path = d.path().join("links.zip");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("main.tex", o).unwrap();
        z.write_all(DOC.as_bytes()).unwrap();
        z.add_symlink("passwd.tex", "/etc/passwd", o).unwrap();
        z.finish().unwrap();
        let r = s.import_zip(&path, Engine::Pdflatex).unwrap();
        assert_eq!((r.files, r.skipped), (1, 1));
        assert!(!r.project.files_dir().join("passwd.tex").exists());
    }

    #[test]
    fn rejects_bad_input_and_leaves_nothing() {
        let (d, s) = store();
        let junk = d.path().join("junk.zip");
        std::fs::write(&junk, "not a zip").unwrap();
        assert!(s.import_zip(&junk, Engine::Pdflatex).unwrap_err().contains("not a valid"));
        let photos = make_zip(d.path(), "photos.zip", &[("a.png", "x")]);
        assert!(s.import_zip(&photos, Engine::Pdflatex).unwrap_err().contains("no .tex"));
        assert!(s.import_zip(&d.path().join("missing.zip"), Engine::Pdflatex).is_err());
        assert!(s.list().is_empty());
        assert_eq!(std::fs::read_dir(d.path().join("data/projects")).unwrap().count(), 0);
    }

    #[test]
    fn main_file_and_engine_detection() {
        let (d, s) = store();
        let xe = "% !TEX program = xelatex\n\\documentclass{article}\n\\begin{document}\\end{document}";
        let z = make_zip(
            d.path(),
            "x.zip",
            &[("preamble.tex", "\\usepackage{amsmath}"), ("src/paper.tex", xe)],
        );
        let r = s.import_zip(&z, Engine::Pdflatex).unwrap();
        assert_eq!(r.project.meta.main_file, "src/paper.tex");
        assert_eq!(r.project.meta.engine, Engine::Xelatex);

        assert_eq!(detect_engine("%!TeX TS-program = LuaLaTeX\n", Engine::Pdflatex), Engine::Lualatex);
        assert_eq!(detect_engine("\\usepackage{fontspec}", Engine::Pdflatex), Engine::Xelatex);
        assert_eq!(detect_engine("% \\usepackage{fontspec}", Engine::Lualatex), Engine::Lualatex);
        assert_eq!(detect_engine("\\documentclass{article}", Engine::Lualatex), Engine::Lualatex);
        // A commented-out \documentclass does not make a main file.
        assert!(!has_documentclass("% \\documentclass{article}"));
    }
}
