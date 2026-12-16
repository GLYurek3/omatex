//! Projects and user templates on disk.
//!
//! ```text
//! <data>/projects/<id>/project.toml   metadata (name, tags, archived, ...)
//! <data>/projects/<id>/files/         the project's files: a git repository
//! <data>/projects/<id>/build/         compiler output (not versioned)
//! <data>/templates/<id>/template.toml
//! <data>/templates/<id>/files/
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Engine;
use crate::templates::{BUILTINS, GITIGNORE};
use crate::util;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub name: String,
    pub created: i64,
    pub modified: i64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub trashed: bool,
    /// Shown at the top of the project list.
    #[serde(default)]
    pub pinned: bool,
    #[serde(default = "default_main")]
    pub main_file: String,
    #[serde(default)]
    pub engine: Engine,
}

fn default_main() -> String {
    "main.tex".into()
}

#[derive(Clone, Debug)]
pub struct Project {
    pub id: String,
    pub dir: PathBuf,
    pub meta: ProjectMeta,
}

impl Project {
    pub fn files_dir(&self) -> PathBuf {
        self.dir.join("files")
    }
    pub fn build_dir(&self) -> PathBuf {
        self.dir.join("build")
    }
    pub fn pdf_path(&self) -> PathBuf {
        let stem = Path::new(&self.meta.main_file)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("main");
        self.build_dir().join(format!("{stem}.pdf"))
    }
    fn meta_path(&self) -> PathBuf {
        self.dir.join("project.toml")
    }
    pub fn save_meta(&self) -> Result<(), String> {
        let text = toml::to_string_pretty(&self.meta).map_err(|e| e.to_string())?;
        util::write_atomic(&self.meta_path(), text.as_bytes()).map_err(|e| e.to_string())
    }
    pub fn touch(&mut self) {
        self.meta.modified = now();
        let _ = self.save_meta();
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TemplateMeta {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_main")]
    pub main_file: String,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub engine: Engine,
}

#[derive(Clone, Debug)]
pub struct Template {
    pub id: String,
    pub meta: TemplateMeta,
    /// `None` for built-in templates.
    pub dir: Option<PathBuf>,
}

impl Template {
    pub fn is_builtin(&self) -> bool {
        self.dir.is_none()
    }
}

/// Where the cursor was in each file when the project was last closed.
/// Kept next to `project.toml`, outside the git repository.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Positions {
    /// When they were saved (Unix seconds).
    pub saved: i64,
    /// The file that was open, relative to `files/`.
    pub file: Option<String>,
    /// Line and column (from 0) per file, relative to `files/`.
    pub cursors: std::collections::BTreeMap<String, [usize; 2]>,
}

impl Positions {
    /// Whether these are recent enough to return to: saved less than
    /// `max_days` days before `now`.
    pub fn fresh(&self, now: i64, max_days: u32) -> bool {
        let age = now.saturating_sub(self.saved);
        age >= 0 && age < i64::from(max_days) * 86_400
    }
}

impl Project {
    fn positions_path(&self) -> PathBuf {
        self.dir.join("positions.toml")
    }

    /// The saved positions, if there are any.
    pub fn load_positions(&self) -> Option<Positions> {
        let text = std::fs::read_to_string(self.positions_path()).ok()?;
        toml::from_str(&text).ok()
    }

    pub fn save_positions(&self, p: &Positions) -> Result<(), String> {
        let text = toml::to_string_pretty(p).map_err(|e| e.to_string())?;
        util::write_atomic(&self.positions_path(), text.as_bytes()).map_err(|e| e.to_string())
    }
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn new_id() -> String {
    let t = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let u = uuid::Uuid::new_v4().simple().to_string();
    format!("{t}-{}", &u[..8])
}

pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn open(root: PathBuf) -> Result<Self, String> {
        for d in ["projects", "templates"] {
            std::fs::create_dir_all(root.join(d))
                .map_err(|e| format!("Cannot create {}: {e}", root.join(d).display()))?;
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn projects_dir(&self) -> PathBuf {
        self.root.join("projects")
    }

    fn templates_dir(&self) -> PathBuf {
        self.root.join("templates")
    }

    pub fn list(&self) -> Vec<Project> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(self.projects_dir()) else {
            return out;
        };
        for e in rd.flatten() {
            let dir = e.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(id) = dir.file_name().and_then(|s| s.to_str()).map(String::from) else {
                continue;
            };
            if let Some(meta) = std::fs::read_to_string(dir.join("project.toml"))
                .ok()
                .and_then(|s| toml::from_str::<ProjectMeta>(&s).ok())
            {
                out.push(Project { id, dir, meta });
            }
        }
        out.sort_by(|a, b| b.meta.modified.cmp(&a.meta.modified));
        out
    }

    pub fn get(&self, id: &str) -> Option<Project> {
        let dir = self.projects_dir().join(id);
        let meta =
            toml::from_str::<ProjectMeta>(&std::fs::read_to_string(dir.join("project.toml")).ok()?)
                .ok()?;
        Some(Project {
            id: id.to_string(),
            dir,
            meta,
        })
    }

    pub(crate) fn new_project_dir(
        &self,
        name: &str,
        main_file: &str,
        engine: Engine,
    ) -> Result<Project, String> {
        let id = new_id();
        let dir = self.projects_dir().join(&id);
        std::fs::create_dir_all(dir.join("files")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(dir.join("build")).map_err(|e| e.to_string())?;
        let t = now();
        let p = Project {
            id,
            dir,
            meta: ProjectMeta {
                name: name.trim().to_string(),
                created: t,
                modified: t,
                tags: Vec::new(),
                archived: false,
                trashed: false,
                pinned: false,
                main_file: main_file.to_string(),
                engine,
            },
        };
        p.save_meta()?;
        Ok(p)
    }

    pub(crate) fn finish_new(&self, p: &Project, message: &str) -> Result<(), String> {
        let files = p.files_dir();
        if !files.join(".gitignore").exists() {
            std::fs::write(files.join(".gitignore"), GITIGNORE).map_err(|e| e.to_string())?;
        }
        crate::git::init(&files)?;
        crate::git::commit_all(&files, message)?;
        Ok(())
    }

    pub fn templates(&self) -> Vec<Template> {
        let mut out: Vec<Template> = BUILTINS
            .iter()
            .map(|b| Template {
                id: b.id.to_string(),
                meta: TemplateMeta {
                    name: b.name.to_string(),
                    description: b.description.to_string(),
                    main_file: b.main_file.to_string(),
                    created: 0,
                    engine: Engine::Pdflatex,
                },
                dir: None,
            })
            .collect();
        let mut user = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.templates_dir()) {
            for e in rd.flatten() {
                let dir = e.path();
                let Some(id) = dir.file_name().and_then(|s| s.to_str()).map(String::from) else {
                    continue;
                };
                if let Some(meta) = std::fs::read_to_string(dir.join("template.toml"))
                    .ok()
                    .and_then(|s| toml::from_str::<TemplateMeta>(&s).ok())
                {
                    user.push(Template {
                        id,
                        meta,
                        dir: Some(dir),
                    });
                }
            }
        }
        user.sort_by_key(|a| a.meta.name.to_lowercase());
        out.extend(user);
        // The order the user chose; templates it does not name (new ones)
        // come after, in the usual order.
        let order = self.template_order();
        if !order.is_empty() {
            let rank = |id: &str| order.iter().position(|o| o == id).unwrap_or(usize::MAX);
            // A stable sort keeps the usual order among the unnamed.
            out.sort_by_key(|t| rank(&t.id));
        }
        out
    }

    fn template_order_path(&self) -> PathBuf {
        self.templates_dir().join("order.txt")
    }

    /// The template ids in the order the user put them (empty: the usual
    /// order, built-in ones first).
    pub fn template_order(&self) -> Vec<String> {
        std::fs::read_to_string(self.template_order_path())
            .map(|s| {
                s.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Remember the order of the templates; an empty list goes back to the
    /// usual order.
    pub fn set_template_order(&self, ids: &[String]) -> Result<(), String> {
        let path = self.template_order_path();
        if ids.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        std::fs::create_dir_all(self.templates_dir()).map_err(|e| e.to_string())?;
        let mut text = ids.join("\n");
        text.push('\n');
        util::write_atomic(&path, text.as_bytes()).map_err(|e| e.to_string())
    }

    /// Create a project from a template (built-in or user).
    pub fn create(&self, name: &str, template_id: &str) -> Result<Project, String> {
        let name = if name.trim().is_empty() {
            "Untitled Project"
        } else {
            name
        };
        if let Some(b) = BUILTINS.iter().find(|b| b.id == template_id) {
            let p = self.new_project_dir(name, b.main_file, Engine::Pdflatex)?;
            for (path, content) in b.files {
                let dst = p.files_dir().join(path);
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let content = if *path == b.main_file {
                    content.replace("{Untitled}", &format!("{{{}}}", latex_escape(name)))
                } else {
                    content.to_string()
                };
                std::fs::write(dst, content).map_err(|e| e.to_string())?;
            }
            self.finish_new(&p, &format!("Create project from template \"{}\"", b.name))?;
            return Ok(p);
        }
        let t = self
            .templates()
            .into_iter()
            .find(|t| t.id == template_id)
            .ok_or("Template not found")?;
        let tdir = t.dir.clone().ok_or("Template not found")?;
        let p = self.new_project_dir(name, &t.meta.main_file, t.meta.engine)?;
        util::copy_dir(&tdir.join("files"), &p.files_dir(), &|rel| {
            util::is_git_path(rel)
        })
        .map_err(|e| e.to_string())?;
        self.finish_new(
            &p,
            &format!("Create project from template \"{}\"", t.meta.name),
        )?;
        Ok(p)
    }

    /// Duplicate a project's current files into a new project with fresh history.
    pub fn copy(&self, src: &Project, new_name: &str) -> Result<Project, String> {
        let mut p = self.new_project_dir(new_name, &src.meta.main_file, src.meta.engine)?;
        p.meta.tags = src.meta.tags.clone();
        p.save_meta()?;
        util::copy_dir(&src.files_dir(), &p.files_dir(), &|rel| {
            util::is_git_path(rel)
        })
        .map_err(|e| e.to_string())?;
        self.finish_new(&p, &format!("Copy of \"{}\"", src.meta.name))?;
        Ok(p)
    }

    pub fn delete_forever(&self, p: &Project) -> Result<(), String> {
        // Refuse to delete anything outside our projects folder.
        let dir = p.dir.canonicalize().map_err(|e| e.to_string())?;
        let root = self
            .projects_dir()
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if dir.parent() != Some(root.as_path()) {
            return Err("Refusing to delete a folder outside the projects directory".into());
        }
        std::fs::remove_dir_all(dir).map_err(|e| e.to_string())
    }

    pub fn save_as_template(
        &self,
        p: &Project,
        name: &str,
        description: &str,
    ) -> Result<Template, String> {
        let id = new_id();
        let dir = self.templates_dir().join(&id);
        std::fs::create_dir_all(dir.join("files")).map_err(|e| e.to_string())?;
        util::copy_dir(&p.files_dir(), &dir.join("files"), &|rel| {
            util::is_git_path(rel)
        })
        .map_err(|e| e.to_string())?;
        let meta = TemplateMeta {
            name: if name.trim().is_empty() {
                p.meta.name.clone()
            } else {
                name.trim().to_string()
            },
            description: description.trim().to_string(),
            main_file: p.meta.main_file.clone(),
            created: now(),
            engine: p.meta.engine,
        };
        let text = toml::to_string_pretty(&meta).map_err(|e| e.to_string())?;
        util::write_atomic(&dir.join("template.toml"), text.as_bytes())
            .map_err(|e| e.to_string())?;
        Ok(Template {
            id,
            meta,
            dir: Some(dir),
        })
    }

    pub fn delete_template(&self, t: &Template) -> Result<(), String> {
        let dir = t
            .dir
            .as_ref()
            .ok_or("Built-in templates cannot be deleted")?;
        let dir = dir.canonicalize().map_err(|e| e.to_string())?;
        let root = self
            .templates_dir()
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if dir.parent() != Some(root.as_path()) {
            return Err("Refusing to delete a folder outside the templates directory".into());
        }
        std::fs::remove_dir_all(dir).map_err(|e| e.to_string())
    }

    pub fn all_tags(&self, projects: &[Project]) -> Vec<(String, usize)> {
        let mut map: std::collections::BTreeMap<String, usize> = Default::default();
        for p in projects.iter().filter(|p| !p.meta.trashed) {
            for t in &p.meta.tags {
                *map.entry(t.clone()).or_default() += 1;
            }
        }
        let mut v: Vec<_> = map.into_iter().collect();
        v.sort_by_key(|a| a.0.to_lowercase());
        v
    }
}

fn latex_escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '&' | '%' | '$' | '#' | '_' | '{' | '}' => {
                o.push('\\');
                o.push(c);
            }
            '~' => o.push_str("\\textasciitilde{}"),
            '^' => o.push_str("\\textasciicircum{}"),
            '\\' => o.push_str("\\textbackslash{}"),
            _ => o.push(c),
        }
    }
    o
}

/// Zip a project's files (without `.git`) to `out`.
/// A file's modification time (local), as a zip timestamp.
fn zip_time(path: &Path) -> zip::DateTime {
    use chrono::{Datelike, Timelike};
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .map(chrono::DateTime::<chrono::Local>::from)
        .and_then(|d| {
            zip::DateTime::from_date_and_time(
                d.year() as u16,
                d.month() as u8,
                d.day() as u8,
                d.hour() as u8,
                d.minute() as u8,
                d.second() as u8,
            )
            .ok()
        })
        .unwrap_or_default()
}

pub fn zip_project(p: &Project, out: &Path) -> Result<(), String> {
    use std::io::Write;
    let src = p.files_dir();
    let file =
        std::fs::File::create(out).map_err(|e| format!("Cannot create {}: {e}", out.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);
    for entry in walkdir::WalkDir::new(&src).min_depth(1).sort_by_file_name() {
        let entry = entry.map_err(|e| e.to_string())?;
        let rel = entry.path().strip_prefix(&src).map_err(|e| e.to_string())?;
        if util::is_git_path(rel) {
            continue;
        }
        let name = rel.to_string_lossy().replace('\\', "/");
        let opts = opts.last_modified_time(zip_time(entry.path()));
        if entry.file_type().is_dir() {
            zip.add_directory(format!("{name}/"), opts)
                .map_err(|e| e.to_string())?;
        } else if entry.file_type().is_file() {
            zip.start_file(name, opts).map_err(|e| e.to_string())?;
            let data = std::fs::read(entry.path()).map_err(|e| e.to_string())?;
            zip.write_all(&data).map_err(|e| e.to_string())?;
        }
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().to_path_buf()).unwrap();
        (d, s)
    }

    #[test]
    fn positions_round_trip_and_age() {
        let (_d, s) = store();
        let p = s.create("P", "builtin-article").unwrap();
        assert_eq!(p.load_positions(), None);
        let mut pos = Positions {
            saved: 1_000_000,
            file: Some("chapters/one two.tex".into()),
            ..Default::default()
        };
        pos.cursors.insert("chapters/one two.tex".into(), [12, 4]);
        pos.cursors.insert("main.tex".into(), [0, 0]);
        p.save_positions(&pos).unwrap();
        assert_eq!(p.load_positions(), Some(pos.clone()));
        // Still inside git's ignore? It is outside files/ altogether.
        assert!(!p.files_dir().join("positions.toml").exists());
        let day = 86_400;
        assert!(pos.fresh(1_000_000, 90));
        assert!(pos.fresh(1_000_000 + 89 * day, 90));
        assert!(!pos.fresh(1_000_000 + 90 * day, 90));
        assert!(pos.fresh(1_000_000 + 90 * day, 91));
        // A clock that went backwards does not count as fresh.
        assert!(!pos.fresh(1_000_000 - day, 90));
        // A broken file is ignored.
        std::fs::write(p.dir.join("positions.toml"), "saved = [").unwrap();
        assert_eq!(p.load_positions(), None);
    }

    #[test]
    fn templates_keep_the_order_the_user_chose() {
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(d.path().to_path_buf()).unwrap();
        let usual: Vec<String> = store.templates().into_iter().map(|t| t.id).collect();
        assert!(usual.len() > 3);
        assert!(store.template_order().is_empty());
        // The last built-in one first, then the first.
        let chosen = vec![usual[usual.len() - 1].clone(), usual[0].clone()];
        store.set_template_order(&chosen).unwrap();
        let now: Vec<String> = store.templates().into_iter().map(|t| t.id).collect();
        assert_eq!(now[..2], chosen[..]);
        // The rest keep their usual order after them.
        let rest: Vec<String> = usual[1..usual.len() - 1].to_vec();
        assert_eq!(now[2..], rest[..]);
        // A template saved later comes at the end; unknown ids are ignored.
        let mut with_gone = chosen.clone();
        with_gone.insert(1, "deleted-template".into());
        store.set_template_order(&with_gone).unwrap();
        let p = store.create("P", "builtin-blank").unwrap();
        let t = store.save_as_template(&p, "Mine", "").unwrap();
        let now: Vec<String> = store.templates().into_iter().map(|t| t.id).collect();
        assert_eq!(now.len(), usual.len() + 1);
        assert_eq!(now[..2], chosen[..]);
        assert_eq!(now.last(), Some(&t.id));
        // The order file is not taken for a template.
        assert!(!now.iter().any(|id| id == "order.txt"));
        // Reset.
        store.set_template_order(&[]).unwrap();
        store.set_template_order(&[]).unwrap();
        let now: Vec<String> = store.templates().into_iter().map(|t| t.id).collect();
        assert_eq!(now[..usual.len()], usual[..]);
    }

    #[test]
    fn create_copy_tag_archive_delete() {
        let (_d, s) = store();
        let p = s.create("My Paper", "builtin-article").unwrap();
        assert!(p.files_dir().join("main.tex").exists());
        assert!(p.files_dir().join("references.bib").exists());
        assert_eq!(crate::git::log(&p.files_dir(), 5).unwrap().len(), 1);
        assert_eq!(s.list().len(), 1);

        let mut p2 = s.get(&p.id).unwrap();
        p2.meta.tags = vec!["thesis".into(), "draft".into()];
        p2.meta.archived = true;
        p2.save_meta().unwrap();
        let again = s.get(&p.id).unwrap();
        assert!(again.meta.archived);
        assert_eq!(
            s.all_tags(&s.list()),
            vec![("draft".to_string(), 1), ("thesis".to_string(), 1)]
        );

        let c = s.copy(&again, "Copy of My Paper").unwrap();
        assert!(c.files_dir().join("main.tex").exists());
        assert_eq!(c.meta.tags, again.meta.tags);
        assert_eq!(crate::git::log(&c.files_dir(), 5).unwrap().len(), 1);
        assert_eq!(s.list().len(), 2);

        s.delete_forever(&c).unwrap();
        assert_eq!(s.list().len(), 1);
    }

    #[test]
    fn blank_title_uses_name() {
        let (_d, s) = store();
        let p = s.create("Notes & Ideas", "builtin-blank").unwrap();
        let main = std::fs::read_to_string(p.files_dir().join("main.tex")).unwrap();
        assert!(main.contains("\\title{Notes \\& Ideas}"), "{main}");
    }

    #[test]
    fn user_templates() {
        let (_d, s) = store();
        let p = s.create("Base", "builtin-report").unwrap();
        std::fs::write(p.files_dir().join("extra.sty"), "% style").unwrap();
        let t = s.save_as_template(&p, "My Report", "with style").unwrap();
        assert!(
            s.templates()
                .iter()
                .any(|x| x.id == t.id && !x.is_builtin())
        );
        let q = s.create("From mine", &t.id).unwrap();
        assert!(q.files_dir().join("extra.sty").exists());
        assert!(q.files_dir().join("chapters/introduction.tex").exists());
        assert!(
            !q.files_dir()
                .join(".git")
                .join("..")
                .join("missing")
                .exists()
        );
        s.delete_template(&t).unwrap();
        assert!(!s.templates().iter().any(|x| x.id == t.id));
        assert!(s.delete_template(&s.templates()[0]).is_err());
    }

    #[test]
    fn zip_excludes_git() {
        let (d, s) = store();
        let p = s.create("Zip me", "builtin-report").unwrap();
        let out = d.path().join("out.zip");
        zip_project(&p, &out).unwrap();
        let f = std::fs::File::open(&out).unwrap();
        let mut z = zip::ZipArchive::new(f).unwrap();
        let names: Vec<String> = (0..z.len())
            .map(|i| z.by_index(i).unwrap().name().to_string())
            .collect();
        assert!(names.contains(&"main.tex".to_string()));
        assert!(names.contains(&"chapters/introduction.tex".to_string()));
        assert!(!names.iter().any(|n| n.starts_with(".git/")));
    }
}
