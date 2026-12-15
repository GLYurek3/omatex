//! Change files: a project's history in one file to send to collaborators.
//!
//! A change file (`.omatex`) is a zip with two entries:
//! - `omatex-changes.toml`: who sent it and what project it is ([`Header`]);
//! - `history.bundle`: a git bundle with the sender's whole history.
//!
//! The whole history is sent every time, so the receiver can always merge
//! it, whatever they already have. Getting changes commits the receiver's
//! work first, fetches the bundle beside their branch and plans the merge
//! with `git merge-tree`, which leaves the files alone. Clashes are settled
//! in the merge screen; only then does the real merge run.
//!
//! A change file is untrusted: git checks every object it fetches
//! (`transfer.fsckObjects`), and histories with symbolic links or
//! submodules are refused, so nothing in a project can point outside it.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};

use crate::config::Engine;
use crate::git::{self, Commit};
use crate::merge3::{self, Part, Pick};
use crate::project::{Project, Store};
use crate::util;

/// The file extension of change files.
pub const EXT: &str = "omatex";
const HEADER_NAME: &str = "omatex-changes.toml";
const BUNDLE_NAME: &str = "history.bundle";
/// The newest change-file format this version reads and writes.
const FORMAT: u32 = 1;
/// Incoming history waits here until it is merged or dropped.
pub const INCOMING: &str = "refs/omatex/incoming";
const MAX_HEADER: u64 = 64 * 1024;
const MAX_BUNDLE: u64 = 2 * 1024 * 1024 * 1024;
/// At most this many incoming versions are listed.
const LIST_LIMIT: usize = 200;

/// What a change file says about itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Header {
    pub format: u32,
    /// Who sent it.
    pub sender: String,
    /// The project's name on the sender's side.
    pub project: String,
    pub main_file: String,
    pub engine: Engine,
    /// The sender's branch.
    pub branch: String,
    /// When it was made (Unix seconds).
    pub sent: i64,
    /// The newest version in it.
    pub head: String,
    /// The first versions of its history; they tell which project it is.
    pub roots: Vec<String>,
}

pub fn is_change_file(p: &Path) -> bool {
    p.extension().is_some_and(|x| x.eq_ignore_ascii_case(EXT))
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

// ------------------------------------------------------------------ writing

/// Commit the current work and write the project's history to a change
/// file in `out_dir`. Returns the file.
pub fn export(p: &Project, out_dir: &Path) -> Result<PathBuf, String> {
    let dir = p.files_dir();
    git::commit_all(&dir, "Snapshot before sending changes")?;
    let head = git::rev_parse(&dir, "HEAD")?;
    let sender = git::author_name(&dir);
    let header = Header {
        format: FORMAT,
        sender: sender.clone(),
        project: p.meta.name.clone(),
        main_file: p.meta.main_file.clone(),
        engine: p.meta.engine,
        branch: git::current_branch(&dir).unwrap_or_else(|| "main".into()),
        sent: crate::project::now(),
        head,
        roots: git::roots(&dir, "HEAD"),
    };
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let out = util::unique_path(out_dir, &format!("{} (from {sender})", p.meta.name), EXT);
    let bundle = p.dir.join("outgoing.bundle");
    let part = out.with_extension(format!("{EXT}.part"));
    let r = (|| {
        let mut c = git::git(&dir);
        c.args(["bundle", "create", "-q"]).arg(&bundle).arg("HEAD");
        git::run(c)?;
        write_container(&header, &bundle, &part)?;
        std::fs::rename(&part, &out).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_file(&bundle);
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r.map(|()| out)
}

fn write_container(header: &Header, bundle: &Path, out: &Path) -> Result<(), String> {
    let text = toml::to_string_pretty(header).map_err(|e| e.to_string())?;
    let file = std::fs::File::create(out).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let deflate = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    // A bundle is compressed already.
    let stored = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .large_file(true);
    zip.start_file(HEADER_NAME, deflate)
        .map_err(|e| e.to_string())?;
    zip.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    zip.start_file(BUNDLE_NAME, stored)
        .map_err(|e| e.to_string())?;
    let mut b = std::fs::File::open(bundle).map_err(|e| e.to_string())?;
    std::io::copy(&mut b, &mut zip).map_err(|e| e.to_string())?;
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

// ------------------------------------------------------------------ reading

/// Read a change file's header and, with `bundle_to`, unpack its history
/// there.
pub fn read(file: &Path, bundle_to: Option<&Path>) -> Result<Header, String> {
    let name = file_name(file);
    let not_ours = || format!("{name} is not an OmaTeX change file");
    let f = std::fs::File::open(file).map_err(|e| format!("Cannot open {name}: {e}"))?;
    let mut zip = zip::ZipArchive::new(f).map_err(|_| not_ours())?;
    let header: Header = {
        let entry = zip.by_name(HEADER_NAME).map_err(|_| not_ours())?;
        let mut text = String::new();
        entry
            .take(MAX_HEADER)
            .read_to_string(&mut text)
            .map_err(|_| not_ours())?;
        toml::from_str(&text).map_err(|_| not_ours())?
    };
    if header.format > FORMAT {
        return Err(format!(
            "{name} was made by a newer OmaTeX. Update OmaTeX to open it."
        ));
    }
    if let Some(to) = bundle_to {
        let entry = zip.by_name(BUNDLE_NAME).map_err(|_| not_ours())?;
        let mut out = std::fs::File::create(to).map_err(|e| e.to_string())?;
        let n = std::io::copy(&mut entry.take(MAX_BUNDLE + 1), &mut out)
            .map_err(|e| format!("{name} is damaged: {e}"))?;
        if n > MAX_BUNDLE {
            let _ = std::fs::remove_file(to);
            return Err(format!("{name} is too large"));
        }
    }
    Ok(header)
}

/// Fetch a bundle's history into [`INCOMING`], checking every object.
fn fetch(dir: &Path, bundle: &Path) -> Result<(), String> {
    let mut c = git::git(dir);
    c.args([
        "-c",
        "transfer.fsckObjects=true",
        "fetch",
        "-q",
        "--no-tags",
    ])
    .args(["--no-write-fetch-head", "--end-of-options"])
    .arg(bundle)
    .arg(format!("+HEAD:{INCOMING}"));
    git::run(c).map_err(|e| format!("The change file's history is damaged or unsafe ({e})"))?;
    Ok(())
}

/// Refuse histories that bring symbolic links or submodules: they could
/// point the editor at files outside the project. `since` limits the check
/// to versions that are new here.
fn check_safe(dir: &Path, since: Option<&str>) -> Result<(), String> {
    let mut c = git::git(dir);
    c.args([
        "log",
        "-m",
        "--root",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        "--format=",
    ])
    .arg(INCOMING);
    if let Some(s) = since {
        c.arg("--not").arg(s);
    }
    c.arg("--");
    let out = git::text(git::run(c)?);
    for line in out.lines() {
        // ":100644 120000 <old> <new> A\tpath"
        let Some(rest) = line.strip_prefix(':') else {
            continue;
        };
        let new_mode = rest.split(' ').nth(1).unwrap_or("");
        if new_mode == "120000" || new_mode == "160000" {
            let path = line.split('\t').nth(1).unwrap_or("?");
            return Err(format!(
                "The change file contains a link or submodule ({path}), which OmaTeX does not accept"
            ));
        }
    }
    Ok(())
}

/// Drop incoming history that was not merged.
pub fn drop_incoming(dir: &Path) {
    let mut c = git::git(dir);
    c.args(["update-ref", "-d", INCOMING]);
    let _ = git::run(c);
}

// ------------------------------------------------------------------ planning

/// A file the two sides changed in ways git cannot merge on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Clash {
    /// Relative to the project's files, with `/`.
    pub path: String,
    pub kind: ClashKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClashKind {
    /// Both changed this text file; settle each clash in it.
    Text(Vec<Part>),
    /// Keep one side's file as a whole: a file that is not text, or one
    /// that a side deleted (or renamed). `None` is a deleted file.
    Whole {
        mine: Option<Vec<u8>>,
        theirs: Option<Vec<u8>>,
        pick: Option<Pick>,
    },
}

impl Clash {
    /// How many choices this file needs, and how many are made.
    pub fn count(&self) -> (usize, usize) {
        match &self.kind {
            ClashKind::Text(parts) => merge3::count(parts),
            ClashKind::Whole { pick, .. } => (1, usize::from(pick.is_some())),
        }
    }

    /// The file's new contents (`None`: delete it), once everything is
    /// chosen.
    pub fn result(&self) -> Option<Option<Vec<u8>>> {
        match &self.kind {
            ClashKind::Text(parts) => merge3::resolve(parts).map(|s| Some(s.into_bytes())),
            ClashKind::Whole { mine, theirs, pick } => match (*pick)? {
                Pick::Mine => Some(mine.clone()),
                Pick::Theirs => Some(theirs.clone()),
                Pick::Both => None,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// Everything in the file is here already.
    UpToDate,
    /// Only they changed things: take their versions as they are.
    FastForward,
    /// Both changed things; `clashes` (maybe none) need choices first.
    Merge { clashes: Vec<Clash> },
}

/// Changes waiting to be merged.
#[derive(Clone, Debug)]
pub struct Incoming {
    pub header: Header,
    /// The receiver's version when the merge was planned.
    pub ours: String,
    pub theirs: String,
    /// Their versions that are new here, newest first.
    pub commits: Vec<Commit>,
    /// The files they changed: `A`dded, `M`odified or `D`eleted.
    pub files: Vec<(char, String)>,
    pub plan: Plan,
}

impl Incoming {
    /// Choices needed and made, over all files.
    pub fn count(&self) -> (usize, usize) {
        match &self.plan {
            Plan::Merge { clashes } => clashes
                .iter()
                .map(Clash::count)
                .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1)),
            _ => (0, 0),
        }
    }
}

/// Commit the current work, fetch a change file's history and plan the
/// merge. The project's files are not changed. `scratch` is a folder
/// outside the project's files for unpacking.
pub fn receive(dir: &Path, scratch: &Path, file: &Path) -> Result<Incoming, String> {
    git::commit_all(dir, "Snapshot before getting changes")?;
    let bundle = scratch.join("incoming.bundle");
    let header = read(file, Some(&bundle));
    let fetched = header
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|_| fetch(dir, &bundle));
    let _ = std::fs::remove_file(&bundle);
    let header = header?;
    fetched?;
    let r = plan(dir, header);
    if !matches!(&r, Ok(i) if i.plan != Plan::UpToDate) {
        drop_incoming(dir);
    }
    r
}

fn plan(dir: &Path, header: Header) -> Result<Incoming, String> {
    let ours = git::rev_parse(dir, "HEAD")?;
    let theirs = git::rev_parse(dir, INCOMING)?;
    let mut inc = Incoming {
        header,
        ours: ours.clone(),
        theirs: theirs.clone(),
        commits: Vec::new(),
        files: Vec::new(),
        plan: Plan::UpToDate,
    };
    if git::is_ancestor(dir, &theirs, &ours) {
        return Ok(inc);
    }
    if !git::have_common_history(dir, &ours, &theirs) {
        return Err(format!(
            "This change file is for another project (\"{}\"). On the home screen, Import makes it a project of its own.",
            inc.header.project
        ));
    }
    check_safe(dir, Some(&ours))?;
    inc.commits = git::log_range(dir, &format!("{ours}..{theirs}"), LIST_LIMIT)?;
    inc.files = changed_files(dir, &ours, &theirs)?;
    inc.plan = if git::is_ancestor(dir, &ours, &theirs) {
        Plan::FastForward
    } else {
        Plan::Merge {
            clashes: clashes(dir, &ours, &theirs)?,
        }
    };
    Ok(inc)
}

/// The files `theirs` changed since the versions both sides share.
fn changed_files(dir: &Path, ours: &str, theirs: &str) -> Result<Vec<(char, String)>, String> {
    let mut c = git::git(dir);
    c.args(["diff", "--name-status", "--no-renames", "-z"])
        .arg(format!("{ours}...{theirs}"))
        .arg("--");
    let out = git::text(git::run(c)?);
    let mut it = out.split('\0');
    let mut files = Vec::new();
    while let (Some(status), Some(path)) = (it.next(), it.next()) {
        let s = status.chars().next().unwrap_or('M');
        files.push((s, path.to_string()));
    }
    Ok(files)
}

/// What `git merge` would leave unmerged, read from `git merge-tree`.
fn clashes(dir: &Path, ours: &str, theirs: &str) -> Result<Vec<Clash>, String> {
    let mut c = git::git(dir);
    c.args([
        "merge-tree",
        "--write-tree",
        "-z",
        "--no-messages",
        ours,
        theirs,
    ]);
    c.stderr(Stdio::piped()).stdout(Stdio::piped());
    let out = c.output().map_err(|e| format!("could not run git: {e}"))?;
    match out.status.code() {
        Some(0) => return Ok(Vec::new()),
        Some(1) => {}
        _ => return Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
    // "<tree>\0" then "<mode> <object> <stage>\t<path>\0" for each entry.
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut stages: std::collections::BTreeMap<String, [Option<String>; 3]> = Default::default();
    for rec in text.split('\0').skip(1) {
        if rec.is_empty() {
            break;
        }
        let Some((info, path)) = rec.split_once('\t') else {
            continue;
        };
        let f: Vec<&str> = info.split(' ').collect();
        if f.len() != 3 {
            continue;
        }
        let stage: usize = f[2].parse().unwrap_or(0);
        if (1..=3).contains(&stage) {
            stages.entry(path.to_string()).or_default()[stage - 1] = Some(f[1].to_string());
        }
    }
    let mut out = Vec::new();
    for (path, [base, mine, theirs]) in stages {
        let blob = |o: &Option<String>| -> Result<Option<Vec<u8>>, String> {
            match o {
                Some(oid) => blob(dir, oid).map(Some),
                None => Ok(None),
            }
        };
        let (base, mine, theirs) = (blob(&base)?, blob(&mine)?, blob(&theirs)?);
        let kind = match (&mine, &theirs) {
            // Gone on both sides (both renamed it differently): nothing to
            // choose; the path is removed.
            (None, None) => ClashKind::Whole {
                mine: None,
                theirs: None,
                pick: Some(Pick::Mine),
            },
            (Some(m), Some(t)) => match (as_text(m), as_text(t)) {
                (Some(m), Some(t)) => {
                    let base = base.as_deref().and_then(as_text).unwrap_or("");
                    ClashKind::Text(merge3::merge(base, m, t))
                }
                _ => ClashKind::Whole {
                    mine,
                    theirs,
                    pick: None,
                },
            },
            _ => ClashKind::Whole {
                mine,
                theirs,
                pick: None,
            },
        };
        out.push(Clash { path, kind });
    }
    Ok(out)
}

fn blob(dir: &Path, oid: &str) -> Result<Vec<u8>, String> {
    let mut c = git::git(dir);
    c.args(["cat-file", "blob", oid]);
    git::run(c).map(|o| o.stdout)
}

/// The text in `b`, if it is text (UTF-8 without NUL bytes).
pub fn as_text(b: &[u8]) -> Option<&str> {
    if b.contains(&0) {
        return None;
    }
    std::str::from_utf8(b).ok()
}

// ------------------------------------------------------------------ merging

/// Merge the planned changes, with the choices made. Returns a message for
/// the user.
pub fn finish(dir: &Path, inc: &Incoming) -> Result<String, String> {
    let r = finish_inner(dir, inc);
    drop_incoming(dir);
    r
}

fn finish_inner(dir: &Path, inc: &Incoming) -> Result<String, String> {
    let changed =
        || "Your project changed while you were choosing. Get the changes again.".to_string();
    if git::commit_all(dir, "Snapshot before merging changes")?.is_some()
        || git::rev_parse(dir, "HEAD")? != inc.ours
        || git::rev_parse(dir, INCOMING)? != inc.theirs
    {
        return Err(changed());
    }
    let who = &inc.header.sender;
    let n = inc.commits.len();
    let versions = format!("{n} version{}", if n == 1 { "" } else { "s" });
    match &inc.plan {
        Plan::UpToDate => Ok(format!("You already have all of {who}'s changes")),
        Plan::FastForward => {
            let mut c = git::git(dir);
            c.args(["merge", "-q", "--ff-only", INCOMING]);
            git::run(c)?;
            Ok(format!("Took {who}'s changes ({versions})"))
        }
        Plan::Merge { clashes } => {
            if clashes.iter().any(|c| c.result().is_none()) {
                return Err("Choose a side for every clash first".into());
            }
            let message = format!("Merge changes from {who}");
            let mut c = git::git(dir);
            c.args([
                "merge",
                "-q",
                "--no-ff",
                "--no-commit",
                "-m",
                &message,
                INCOMING,
            ]);
            let merged = git::run(git::with_identity(dir, c));
            if let Err(e) = merged
                && !dir.join(".git/MERGE_HEAD").exists()
            {
                return Err(git::explain(e));
            }
            let r = settle(dir, clashes).and_then(|()| {
                let mut c = git::git(dir);
                git::sign_args(&mut c, &git::signing());
                let mut c = git::with_identity(dir, c);
                c.args(["commit", "-q", "--no-verify", "-m", &message]);
                git::run(c).map_err(git::explain)
            });
            if let Err(e) = r {
                let mut c = git::git(dir);
                c.args(["merge", "--abort"]);
                let _ = git::run(c);
                return Err(e);
            }
            Ok(format!("Merged {who}'s changes ({versions})"))
        }
    }
}

/// Write the chosen contents of clashing files and stage everything. Fails
/// if git still has unmerged files the plan did not know about.
fn settle(dir: &Path, clashes: &[Clash]) -> Result<(), String> {
    for c in clashes {
        let path = dir.join(&c.path);
        match c.result() {
            Some(Some(bytes)) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", c.path))?;
            }
            Some(None) => {
                if path.is_file() {
                    std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", c.path))?;
                }
            }
            None => return Err("Choose a side for every clash first".into()),
        }
    }
    let mut add = git::git(dir);
    add.args(["add", "-A"]);
    git::run(add)?;
    let mut c = git::git(dir);
    c.args(["diff", "--name-only", "--diff-filter=U"]);
    let left = git::text(git::run(c)?);
    if !left.trim().is_empty() {
        return Err(format!(
            "git could not merge {} the way it was planned. Nothing changed.",
            left.lines().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ projects

/// The project a change file belongs to: one that shares its history.
/// Trashed projects do not count; the most recently changed one wins.
pub fn find_project(store: &Store, header: &Header) -> Option<Project> {
    let mut found: Vec<Project> = store
        .list()
        .into_iter()
        .filter(|p| !p.meta.trashed)
        .filter(|p| {
            let roots = git::roots(&p.files_dir(), "HEAD");
            roots.iter().any(|r| header.roots.contains(r))
        })
        .collect();
    found.sort_by_key(|p| std::cmp::Reverse(p.meta.modified));
    found.into_iter().next()
}

impl Store {
    /// Make a new project from a change file.
    pub fn import_change_file(&self, file: &Path) -> Result<Project, String> {
        let header = read(file, None)?;
        let name = if header.project.trim().is_empty() {
            "Shared Project".to_string()
        } else {
            header.project.clone()
        };
        let main = util::safe_relative(&header.main_file)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| "main.tex".into());
        let p = self.new_project_dir(&name, &main, header.engine)?;
        let r = (|| {
            let dir = p.files_dir();
            git::init(&dir)?;
            let bundle = p.dir.join("incoming.bundle");
            read(file, Some(&bundle))?;
            let fetched = fetch(&dir, &bundle);
            let _ = std::fs::remove_file(&bundle);
            fetched?;
            check_safe(&dir, None)?;
            let branch = if git::valid_branch_name(&dir, &header.branch) {
                header.branch.clone()
            } else {
                "main".to_string()
            };
            let mut c = git::git(&dir);
            c.args(["checkout", "-q", "-B", &branch, INCOMING, "--"]);
            git::run(c)?;
            drop_incoming(&dir);
            Ok(())
        })();
        if let Err(e) = r {
            let _ = std::fs::remove_dir_all(&p.dir);
            return Err(e);
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex(p: &Project, rel: &str, text: &str) {
        let path = p.files_dir().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read_tex(p: &Project, rel: &str) -> String {
        std::fs::read_to_string(p.files_dir().join(rel)).unwrap()
    }

    /// Alice's project, and Bob's copy of it made from her change file.
    fn pair() -> (tempfile::TempDir, Store, Project, Project) {
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(d.path().join("data")).unwrap();
        let alice = store.create("Paper", "builtin-blank").unwrap();
        tex(&alice, "main.tex", "a\nb\nc\nd\ne\nf\ng\n");
        git::commit_all(&alice.files_dir(), "start").unwrap();
        let out = d.path().join("out");
        let file = export(&alice, &out).unwrap();
        let bob = store.import_change_file(&file).unwrap();
        (d, store, alice, bob)
    }

    fn send(from: &Project, d: &tempfile::TempDir) -> PathBuf {
        export(from, &d.path().join("out")).unwrap()
    }

    fn scratch(p: &Project) -> PathBuf {
        p.dir.clone()
    }

    #[test]
    fn a_change_file_makes_a_matching_project() {
        if !git::available() {
            return;
        }
        let (d, store, alice, bob) = pair();
        assert_ne!(alice.id, bob.id);
        assert_eq!(bob.meta.name, "Paper");
        assert_eq!(read_tex(&bob, "main.tex"), "a\nb\nc\nd\ne\nf\ng\n");
        assert_eq!(
            git::rev_parse(&bob.files_dir(), "HEAD").unwrap(),
            git::rev_parse(&alice.files_dir(), "HEAD").unwrap()
        );
        assert_eq!(
            git::current_branch(&bob.files_dir()).as_deref(),
            Some("main")
        );
        // Both projects match the file; the newer one is found.
        let file = send(&alice, &d);
        let header = read(&file, None).unwrap();
        assert!(find_project(&store, &header).is_some());
        // Nothing is left behind in Bob's repository.
        assert!(git::rev_parse(&bob.files_dir(), INCOMING).is_err());
    }

    #[test]
    fn getting_your_own_changes_back_is_up_to_date() {
        if !git::available() {
            return;
        }
        let (d, _store, alice, _bob) = pair();
        let file = send(&alice, &d);
        let inc = receive(&alice.files_dir(), &scratch(&alice), &file).unwrap();
        assert_eq!(inc.plan, Plan::UpToDate);
        assert!(git::rev_parse(&alice.files_dir(), INCOMING).is_err());
    }

    #[test]
    fn only_their_changes_fast_forward() {
        if !git::available() {
            return;
        }
        let (d, _store, alice, bob) = pair();
        tex(&alice, "main.tex", "a\nB\nc\nd\ne\nf\ng\n");
        tex(&alice, "sec/intro.tex", "intro\n");
        let file = send(&alice, &d);
        let inc = receive(&bob.files_dir(), &scratch(&bob), &file).unwrap();
        assert_eq!(inc.plan, Plan::FastForward);
        assert_eq!(inc.commits.len(), 1);
        assert_eq!(inc.commits[0].subject, "Snapshot before sending changes");
        assert!(inc.files.contains(&('A', "sec/intro.tex".to_string())));
        assert!(inc.files.contains(&('M', "main.tex".to_string())));
        // Planning changed nothing.
        assert_eq!(read_tex(&bob, "main.tex"), "a\nb\nc\nd\ne\nf\ng\n");
        let msg = finish(&bob.files_dir(), &inc).unwrap();
        assert!(msg.contains("1 version"), "{msg}");
        assert_eq!(read_tex(&bob, "main.tex"), "a\nB\nc\nd\ne\nf\ng\n");
        assert_eq!(read_tex(&bob, "sec/intro.tex"), "intro\n");
        assert!(git::rev_parse(&bob.files_dir(), INCOMING).is_err());
    }

    #[test]
    fn separate_changes_merge_without_questions() {
        if !git::available() {
            return;
        }
        let (d, _store, alice, bob) = pair();
        tex(&alice, "main.tex", "A\nb\nc\nd\ne\nf\ng\n");
        tex(&bob, "main.tex", "a\nb\nc\nd\ne\nf\nG\n");
        tex(&bob, "notes.tex", "bob\n");
        let file = send(&alice, &d);
        let inc = receive(&bob.files_dir(), &scratch(&bob), &file).unwrap();
        assert_eq!(inc.plan, Plan::Merge { clashes: vec![] });
        // Bob's work was committed before planning.
        assert!(!git::has_changes(&bob.files_dir()));
        finish(&bob.files_dir(), &inc).unwrap();
        assert_eq!(read_tex(&bob, "main.tex"), "A\nb\nc\nd\ne\nf\nG\n");
        assert_eq!(read_tex(&bob, "notes.tex"), "bob\n");
        let log = git::log(&bob.files_dir(), 1).unwrap();
        assert_eq!(
            log[0].subject,
            format!("Merge changes from {}", inc.header.sender)
        );
        // Sending the merge back to Alice is a fast-forward.
        let back = send(&bob, &d);
        let inc = receive(&alice.files_dir(), &scratch(&alice), &back).unwrap();
        assert_eq!(inc.plan, Plan::FastForward);
        finish(&alice.files_dir(), &inc).unwrap();
        assert_eq!(read_tex(&alice, "main.tex"), "A\nb\nc\nd\ne\nf\nG\n");
    }

    #[test]
    fn clashes_are_settled_one_by_one() {
        if !git::available() {
            return;
        }
        let (d, _store, alice, bob) = pair();
        tex(&alice, "main.tex", "a\nALICE\nc\nd\ne\nf\nALICE2\n");
        tex(&bob, "main.tex", "a\nBOB\nc\nd\ne\nf\nBOB2\n");
        let file = send(&alice, &d);
        let mut inc = receive(&bob.files_dir(), &scratch(&bob), &file).unwrap();
        assert_eq!(inc.count(), (2, 0));
        // Nothing changes before every clash is settled.
        assert!(finish_inner(&bob.files_dir(), &inc).is_err());
        assert_eq!(read_tex(&bob, "main.tex"), "a\nBOB\nc\nd\ne\nf\nBOB2\n");
        let Plan::Merge { clashes } = &mut inc.plan else {
            panic!("{:?}", inc.plan)
        };
        assert_eq!(clashes.len(), 1);
        assert_eq!(clashes[0].path, "main.tex");
        let ClashKind::Text(parts) = &mut clashes[0].kind else {
            panic!()
        };
        let picks = [Pick::Theirs, Pick::Both];
        let mut k = 0;
        for p in parts.iter_mut() {
            if let Part::Clash { pick, .. } = p {
                *pick = Some(picks[k]);
                k += 1;
            }
        }
        assert_eq!(inc.count(), (2, 2));
        // Planning fetched Alice's history; get it again for finishing.
        let inc2 = receive(&bob.files_dir(), &scratch(&bob), &file).unwrap();
        assert_eq!(inc2.theirs, inc.theirs);
        finish(&bob.files_dir(), &inc).unwrap();
        assert_eq!(
            read_tex(&bob, "main.tex"),
            "a\nALICE\nc\nd\ne\nf\nBOB2\nALICE2\n"
        );
        assert!(!git::has_changes(&bob.files_dir()));
        let log = git::log(&bob.files_dir(), 1).unwrap();
        assert!(log[0].subject.starts_with("Merge changes from"));
    }

    #[test]
    fn deleted_and_binary_files_are_kept_whole() {
        if !git::available() {
            return;
        }
        let (d, _store, alice, bob) = pair();
        tex(&alice, "fig.png", "\0png-alice");
        tex(&bob, "fig.png", "\0png-bob");
        // Alice deletes main.tex; Bob changes it.
        std::fs::remove_file(alice.files_dir().join("main.tex")).unwrap();
        tex(&bob, "main.tex", "a\nb\nchanged\nd\ne\nf\ng\n");
        let file = send(&alice, &d);
        let mut inc = receive(&bob.files_dir(), &scratch(&bob), &file).unwrap();
        let Plan::Merge { clashes } = &mut inc.plan else {
            panic!("{:?}", inc.plan)
        };
        assert_eq!(clashes.len(), 2);
        for c in clashes.iter_mut() {
            let ClashKind::Whole { mine, theirs, pick } = &mut c.kind else {
                panic!("{c:?}")
            };
            match c.path.as_str() {
                "fig.png" => {
                    assert_eq!(theirs.as_deref(), Some(&b"\0png-alice"[..]));
                    *pick = Some(Pick::Theirs);
                }
                "main.tex" => {
                    assert!(mine.is_some() && theirs.is_none());
                    *pick = Some(Pick::Theirs);
                }
                p => panic!("{p}"),
            }
        }
        finish(&bob.files_dir(), &inc).unwrap();
        assert_eq!(
            std::fs::read(bob.files_dir().join("fig.png")).unwrap(),
            b"\0png-alice"
        );
        assert!(!bob.files_dir().join("main.tex").exists());
        assert!(!git::has_changes(&bob.files_dir()));
    }

    #[test]
    fn a_file_for_another_project_is_refused() {
        if !git::available() {
            return;
        }
        let (d, store, alice, _bob) = pair();
        let other = store.create("Other", "builtin-blank").unwrap();
        git::commit_all(&other.files_dir(), "x").unwrap();
        let file = send(&other, &d);
        let e = receive(&alice.files_dir(), &scratch(&alice), &file).unwrap_err();
        assert!(e.contains("another project"), "{e}");
        assert!(git::rev_parse(&alice.files_dir(), INCOMING).is_err());
    }

    #[test]
    fn links_in_a_change_file_are_refused() {
        if !git::available() {
            return;
        }
        let (d, store, alice, bob) = pair();
        std::os::unix::fs::symlink("/etc/passwd", alice.files_dir().join("evil.tex")).unwrap();
        let file = send(&alice, &d);
        let e = receive(&bob.files_dir(), &scratch(&bob), &file).unwrap_err();
        assert!(e.contains("link"), "{e}");
        assert!(!bob.files_dir().join("evil.tex").exists());
        let n = store.list().len();
        assert!(store.import_change_file(&file).is_err());
        assert_eq!(store.list().len(), n, "a failed import leaves nothing");
    }

    #[test]
    fn junk_files_are_not_change_files() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x.omatex");
        std::fs::write(&f, "hello").unwrap();
        assert!(
            read(&f, None)
                .unwrap_err()
                .contains("not an OmaTeX change file")
        );
        // A zip without our header.
        let z = std::fs::File::create(&f).unwrap();
        let mut zip = zip::ZipWriter::new(z);
        zip.start_file("a.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"x").unwrap();
        zip.finish().unwrap();
        assert!(read(&f, None).is_err());
        assert!(is_change_file(Path::new("a/b.OMATEX")));
        assert!(!is_change_file(Path::new("a/b.zip")));
    }
}
