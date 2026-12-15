//! Version history through the system `git`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;

#[derive(Clone, Debug)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub time: i64,
    pub author: String,
    pub subject: String,
    /// Branches and tags pointing at this commit.
    pub refs: Vec<RefName>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefName {
    Branch(String),
    Tag(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub current: bool,
    pub short: String,
    pub time: i64,
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    /// The commit it points at.
    pub commit: String,
    pub short: String,
    pub time: i64,
    /// The tag's message (annotated tags) or the commit's subject.
    pub message: String,
    pub annotated: bool,
}

/// The repository's branches and tags.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refs {
    /// The checked-out branch (`None` when not on a branch).
    pub current: Option<String>,
    pub branches: Vec<Branch>,
    /// Newest first.
    pub tags: Vec<Tag>,
}

/// How commits and tags are signed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signing {
    pub enabled: bool,
    /// A GPG key id or fingerprint; empty uses git's `user.signingkey`.
    pub key: String,
    /// Another GnuPG home (tests).
    pub gnupg_home: Option<PathBuf>,
}

static SIGNING: Mutex<Signing> = Mutex::new(Signing {
    enabled: false,
    key: String::new(),
    gnupg_home: None,
});

/// Set how the app's commits and tags are signed (from Settings).
pub fn set_signing(s: Signing) {
    *SIGNING.lock().unwrap_or_else(|e| e.into_inner()) = s;
}

pub fn signing() -> Signing {
    SIGNING.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The `-c` options (they must come before the subcommand) and environment
/// that make git sign with GPG.
pub(crate) fn sign_args(c: &mut Command, s: &Signing) {
    if let Some(home) = &s.gnupg_home {
        c.env("GNUPGHOME", home);
    }
    if !s.enabled {
        return;
    }
    c.args(["-c", "commit.gpgsign=true", "-c", "gpg.format=openpgp"]);
    if !s.key.trim().is_empty() {
        c.arg("-c").arg(format!("user.signingkey={}", s.key.trim()));
    }
}

/// A clearer message when GPG could not sign.
pub(crate) fn explain(e: String) -> String {
    let l = e.to_lowercase();
    if l.contains("gpg failed to sign")
        || l.contains("failed to sign")
        || l.contains("signing failed")
    {
        let detail = e
            .lines()
            .find(|x| x.to_lowercase().contains("gpg:"))
            .unwrap_or(&e)
            .trim();
        format!(
            "GPG could not sign ({detail}). Check the key in Settings and that you can enter its passphrase."
        )
    } else {
        e
    }
}

pub(crate) fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(dir)
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.quotepath=false",
            "-c",
            "color.ui=false",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    c
}

pub(crate) fn run(mut c: Command) -> Result<Output, String> {
    let out = c.output().map_err(|e| format!("could not run git: {e}"))?;
    if out.status.success() {
        Ok(out)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Fill in an identity when the user has not configured one, so commits work
/// out of the box without touching any git config.
pub(crate) fn with_identity(dir: &Path, mut c: Command) -> Command {
    let configured = |key: &str| {
        git(dir)
            .args(["config", "--get", key])
            .output()
            .map(|o| o.status.success() && !o.stdout.trim_ascii().is_empty())
            .unwrap_or(false)
    };
    if !configured("user.name") {
        let user = std::env::var("USER").unwrap_or_else(|_| "omatex".into());
        c.env("GIT_AUTHOR_NAME", &user)
            .env("GIT_COMMITTER_NAME", &user);
    }
    if !configured("user.email") {
        let user = std::env::var("USER").unwrap_or_else(|_| "omatex".into());
        let email = format!("{user}@localhost");
        c.env("GIT_AUTHOR_EMAIL", &email)
            .env("GIT_COMMITTER_EMAIL", &email);
    }
    c
}

pub fn available() -> bool {
    Command::new("git")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn init(dir: &Path) -> Result<(), String> {
    let mut c = git(dir);
    c.args(["init", "-q", "-b", "main"]);
    run(c).map(|_| ())
}

pub fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists()
}

#[cfg(test)]
pub fn has_changes(dir: &Path) -> bool {
    let mut c = git(dir);
    c.args(["status", "--porcelain", "--untracked-files=all"]);
    run(c)
        .map(|o| !o.stdout.trim_ascii().is_empty())
        .unwrap_or(false)
}

/// Stage everything and commit if anything changed. Returns the new commit's
/// short hash, or `None` when there was nothing to commit.
pub fn commit_all(dir: &Path, message: &str) -> Result<Option<String>, String> {
    commit_all_with(dir, message, &signing())
}

/// [`commit_all`] with the given signing.
pub fn commit_all_with(
    dir: &Path,
    message: &str,
    sign: &Signing,
) -> Result<Option<String>, String> {
    if !is_repo(dir) {
        init(dir)?;
    }
    let mut add = git(dir);
    add.args(["add", "-A"]);
    run(add)?;
    // `diff --cached --quiet` exits 1 when there are staged changes. On an
    // unborn branch (no commits yet) anything staged counts as a change.
    let has_head = {
        let mut c = git(dir);
        c.args(["rev-parse", "--verify", "-q", "HEAD"]);
        c.stdout(Stdio::null()).stderr(Stdio::null());
        c.status().is_ok_and(|s| s.success())
    };
    if has_head {
        let mut diff = git(dir);
        diff.args(["diff", "--cached", "--quiet"]);
        let status = diff.status().map_err(|e| e.to_string())?;
        if status.success() {
            return Ok(None);
        }
    } else {
        let mut ls = git(dir);
        ls.args(["ls-files", "--cached"]);
        let out = run(ls)?;
        if out.stdout.trim_ascii().is_empty() {
            // Nothing tracked yet: create an empty root commit so history exists.
            let mut c = git(dir);
            sign_args(&mut c, sign);
            let mut c = with_identity(dir, c);
            c.args([
                "commit",
                "-q",
                "--no-verify",
                "--allow-empty",
                "-m",
                message,
            ]);
            run(c).map_err(explain)?;
            return head_short(dir).map(Some);
        }
    }
    // Automatic commits get a subject naming what changed.
    let message = if message.starts_with("Auto-commit") && !message.contains(':') {
        format!("{message}: {}", staged_summary(dir))
    } else {
        message.to_string()
    };
    let mut c = git(dir);
    sign_args(&mut c, sign);
    let mut c = with_identity(dir, c);
    c.args(["commit", "-q", "--no-verify", "-m", &message]);
    run(c).map_err(explain)?;
    head_short(dir).map(Some)
}

/// "main.tex, refs.bib and 2 more" for the staged changes.
fn staged_summary(dir: &Path) -> String {
    let mut c = git(dir);
    c.args(["diff", "--cached", "--name-only", "--no-renames"]);
    let names: Vec<String> = run(c)
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    match names.len() {
        0 => "changes".into(),
        1..=3 => names.join(", "),
        n => format!("{} and {} more", names[..2].join(", "), n - 2),
    }
}

/// The full hash `rev` names.
pub fn rev_parse(dir: &Path, rev: &str) -> Result<String, String> {
    let mut c = git(dir);
    c.args(["rev-parse", "--verify", "-q", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"));
    run(c)
        .map(|o| text(o).trim().to_string())
        .map_err(|_| format!("{rev} is not a version in this project"))
}

/// Whether commit `a` is part of `b`'s history (or is `b`).
pub fn is_ancestor(dir: &Path, a: &str, b: &str) -> bool {
    let mut c = git(dir);
    c.args(["merge-base", "--is-ancestor", a, b]);
    c.stdout(Stdio::null()).stderr(Stdio::null());
    c.status().is_ok_and(|s| s.success())
}

/// Whether `a` and `b` share any history.
pub fn have_common_history(dir: &Path, a: &str, b: &str) -> bool {
    let mut c = git(dir);
    c.args(["merge-base", a, b]);
    c.stdout(Stdio::null()).stderr(Stdio::null());
    c.status().is_ok_and(|s| s.success())
}

/// The first commits of `rev`'s history (usually one). They identify a
/// project: copies and collaborators' versions share them.
pub fn roots(dir: &Path, rev: &str) -> Vec<String> {
    let mut c = git(dir);
    c.args(["rev-list", "--max-parents=0", rev, "--"]);
    let mut v: Vec<String> = run(c)
        .map(|o| text(o).lines().map(str::to_string).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// The checked-out branch, if any.
pub fn current_branch(dir: &Path) -> Option<String> {
    let mut c = git(dir);
    c.args(["symbolic-ref", "-q", "--short", "HEAD"]);
    run(c)
        .ok()
        .map(|o| text(o).trim().to_string())
        .filter(|b| !b.is_empty())
}

/// The name commits are made under (git's `user.name`, else the login).
pub fn author_name(dir: &Path) -> String {
    let mut c = with_identity(dir, git(dir));
    c.args(["var", "GIT_AUTHOR_IDENT"]);
    run(c)
        .ok()
        .and_then(|o| {
            let t = text(o);
            t.split(" <").next().map(|n| n.trim().to_string())
        })
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| "someone".into()))
}

/// git's global `user.name`, if set.
pub fn user_name() -> Option<String> {
    let mut c = Command::new("git");
    c.args(["config", "--global", "--get", "user.name"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let o = c.output().ok().filter(|o| o.status.success())?;
    let n = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (!n.is_empty()).then_some(n)
}

/// Whether `name` is a valid branch name.
pub fn valid_branch_name(dir: &Path, name: &str) -> bool {
    check_name(dir, name, false).is_ok_and(|n| n == name)
}

fn head_short(dir: &Path) -> Result<String, String> {
    let mut c = git(dir);
    c.args(["rev-parse", "--short", "HEAD"]);
    run(c).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

pub fn log(dir: &Path, limit: usize) -> Result<Vec<Commit>, String> {
    log_with(dir, limit, &[])
}

/// The commits in `range` (for example `a..b`), newest first.
pub fn log_range(dir: &Path, range: &str, limit: usize) -> Result<Vec<Commit>, String> {
    log_with(dir, limit, &[range, "--"])
}

fn log_with(dir: &Path, limit: usize, extra: &[&str]) -> Result<Vec<Commit>, String> {
    let mut c = git(dir);
    c.args([
        "log",
        &format!("-n{limit}"),
        "--decorate-refs=refs/heads/",
        "--decorate-refs=refs/tags/",
        "--format=%H%x1f%h%x1f%at%x1f%an%x1f%s%x1f%D%x1e",
    ]);
    c.args(extra);
    let out = match run(c) {
        Ok(o) => o,
        // A repository without commits has no log.
        Err(e) if e.contains("does not have any commits") => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .split('\x1e')
        .filter_map(|rec| {
            let rec = rec.trim_matches(|c| c == '\n' || c == '\r');
            let f: Vec<&str> = rec.split('\x1f').collect();
            if f.len() < 5 {
                return None;
            }
            Some(Commit {
                hash: f[0].to_string(),
                short: f[1].to_string(),
                time: f[2].parse().unwrap_or(0),
                author: f[3].to_string(),
                subject: f[4].to_string(),
                refs: f.get(5).map(|d| parse_decorations(d)).unwrap_or_default(),
            })
        })
        .collect())
}

/// "HEAD -> main, tag: v1, draft" → branches and tags.
fn parse_decorations(d: &str) -> Vec<RefName> {
    d.split(", ")
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "HEAD")
        .map(|p| match p.strip_prefix("tag: ") {
            Some(t) => RefName::Tag(t.to_string()),
            None => RefName::Branch(p.strip_prefix("HEAD -> ").unwrap_or(p).to_string()),
        })
        .collect()
}

#[cfg(test)]
pub fn commit_count(dir: &Path) -> usize {
    let mut c = git(dir);
    c.args(["rev-list", "--count", "HEAD"]);
    run(c)
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
}

/// The change a commit introduced, as a patch with a file summary.
pub fn show(dir: &Path, hash: &str) -> Result<String, String> {
    let mut c = git(dir);
    c.args([
        "show",
        "--stat",
        "--patch",
        "--format=%H%n%an  %ad%n%n    %s%n",
        "--date=local",
        "--no-ext-diff",
        hash,
    ]);
    run(c).map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Make the working tree match `hash` exactly (files added later are
/// removed), then record that as a new commit. Current work is committed
/// first, so nothing is ever lost.
pub fn restore(dir: &Path, hash: &str, label: &str) -> Result<Option<String>, String> {
    commit_all(dir, "Snapshot before restore")?;
    let mut c = git(dir);
    c.args([
        "restore",
        &format!("--source={hash}"),
        "--staged",
        "--worktree",
        "--",
        ":/",
    ]);
    run(c)?;
    commit_all(dir, &format!("Restore version {label}"))
}

/// Write the files of `hash` (no `.git`) into a zip archive.
pub fn archive_zip(dir: &Path, hash: &str, out: &Path) -> Result<(), String> {
    let mut c = git(dir);
    c.args(["archive", "--format=zip", "-o"]).arg(out).arg(hash);
    run(c).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_log_restore() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path();
        init(dir).unwrap();
        std::fs::write(dir.join("main.tex"), "v1").unwrap();
        assert!(has_changes(dir));
        let c1 = commit_all(dir, "first").unwrap();
        assert!(c1.is_some());
        assert!(!has_changes(dir));
        assert_eq!(commit_all(dir, "nothing").unwrap(), None);
        std::fs::write(dir.join("main.tex"), "v2").unwrap();
        std::fs::write(dir.join("extra.tex"), "x").unwrap();
        commit_all(dir, "second").unwrap().unwrap();
        let log = log(dir, 10).unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].subject, "second");
        assert_eq!(log[1].subject, "first");
        let patch = show(dir, &log[0].hash).unwrap();
        assert!(patch.contains("+v2"));
        restore(dir, &log[1].hash, &log[1].short).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("main.tex")).unwrap(), "v1");
        assert!(!dir.join("extra.tex").exists());
        assert_eq!(commit_count(dir), 3);
        let zip = dir.join("../out-test.zip");
        archive_zip(dir, &log[0].hash, &zip).unwrap();
        assert!(zip.exists());
        let _ = std::fs::remove_file(zip);
    }

    #[test]
    fn empty_repo() {
        let d = tempfile::tempdir().unwrap();
        init(d.path()).unwrap();
        assert!(log(d.path(), 5).unwrap().is_empty());
        assert!(commit_all(d.path(), "root").unwrap().is_some());
        assert_eq!(log(d.path(), 5).unwrap().len(), 1);
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;
    #[test]
    fn auto_commit_names_changed_files() {
        if !available() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("main.tex"), "a").unwrap();
        commit_all(d.path(), "init").unwrap();
        std::fs::write(d.path().join("main.tex"), "b").unwrap();
        std::fs::write(d.path().join("ref s.bib"), "c").unwrap();
        commit_all(d.path(), "Auto-commit").unwrap();
        let l = log(d.path(), 1).unwrap();
        assert_eq!(l[0].subject, "Auto-commit: main.tex, ref s.bib");
        for i in 0..5 {
            std::fs::write(d.path().join(format!("f{i}.tex")), "x").unwrap();
        }
        commit_all(d.path(), "Auto-commit").unwrap();
        assert_eq!(
            log(d.path(), 1).unwrap()[0].subject,
            "Auto-commit: f0.tex, f1.tex and 3 more"
        );
    }
}

// ------------------------------------------------------------ branches & tags

pub(crate) fn text(o: Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// The repository's branches and tags.
pub fn refs(dir: &Path) -> Result<Refs, String> {
    let mut c = git(dir);
    c.args([
        "for-each-ref",
        "--format=%(refname:lstrip=2)%1f%(HEAD)%1f%(objectname)%1f%(committerdate:unix)%1f%(contents:subject)%1e",
        "refs/heads/",
    ]);
    let mut branches: Vec<Branch> = text(run(c)?)
        .split('\x1e')
        .filter_map(|rec| {
            let f: Vec<&str> = rec.trim_matches('\n').split('\x1f').collect();
            (f.len() >= 5).then(|| Branch {
                name: f[0].to_string(),
                current: f[1] == "*",
                short: f[2].chars().take(7).collect(),
                time: f[3].parse().unwrap_or(0),
                subject: f[4].to_string(),
            })
        })
        .collect();
    branches.sort_by(|a, b| b.current.cmp(&a.current).then(a.name.cmp(&b.name)));
    let mut c = git(dir);
    c.args([
        "for-each-ref",
        "--sort=-creatordate",
        "--format=%(refname:lstrip=2)%1f%(objecttype)%1f%(objectname)%1f%(*objectname)%1f%(creatordate:unix)%1f%(contents:subject)%1e",
        "refs/tags/",
    ]);
    let tags = text(run(c)?)
        .split('\x1e')
        .filter_map(|rec| {
            let f: Vec<&str> = rec.trim_matches('\n').split('\x1f').collect();
            if f.len() < 6 {
                return None;
            }
            let annotated = f[1] == "tag";
            let commit = if annotated { f[3] } else { f[2] }.to_string();
            Some(Tag {
                name: f[0].to_string(),
                short: commit.chars().take(7).collect(),
                commit,
                time: f[4].parse().unwrap_or(0),
                message: f[5].to_string(),
                annotated,
            })
        })
        .collect();
    let mut c = git(dir);
    c.args(["symbolic-ref", "--short", "-q", "HEAD"]);
    let current = run(c)
        .ok()
        .map(|o| text(o).trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(Refs {
        current,
        branches,
        tags,
    })
}

/// Check a new branch or tag name with git's own rules.
fn check_name(dir: &Path, name: &str, tag: bool) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give it a name".into());
    }
    if name.starts_with('-') {
        return Err(format!("\"{name}\" cannot start with \"-\""));
    }
    let mut c = git(dir);
    if tag {
        c.args(["check-ref-format", &format!("refs/tags/{name}")]);
    } else {
        c.args(["check-ref-format", "--branch", name]);
    }
    c.stdout(Stdio::null()).stderr(Stdio::null());
    let ok = c.status().is_ok_and(|s| s.success());
    if !ok || name == "HEAD" || name.contains(char::is_whitespace) {
        return Err(format!(
            "\"{name}\" is not a valid {} name (no spaces, \"..\", \"~\", \"^\", \":\", \"?\", \"*\", \"[\" or \"\\\")",
            if tag { "tag" } else { "branch" }
        ));
    }
    Ok(name.to_string())
}

/// Create a branch at `start` (a commit, or `HEAD`). With `switch`, the new
/// branch is checked out: from `HEAD` the current work comes along to it;
/// from an older version the work is committed on the current branch first.
pub fn create_branch(dir: &Path, name: &str, start: &str, switch: bool) -> Result<String, String> {
    let name = check_name(dir, name, false)?;
    if switch {
        if start != "HEAD" {
            commit_all(dir, &format!("Snapshot before switching to {name}"))?;
        }
        let mut c = git(dir);
        c.args(["switch", "-q", "-c", &name, start]);
        run(c)?;
        Ok(format!("Created branch {name} and switched to it"))
    } else {
        let mut c = git(dir);
        c.args(["branch", &name, start]);
        run(c)?;
        Ok(format!("Created branch {name}"))
    }
}

/// Commit the current work, then check out `name`.
pub fn switch_branch(dir: &Path, name: &str) -> Result<String, String> {
    commit_all(dir, &format!("Snapshot before switching to {name}"))?;
    let mut c = git(dir);
    c.args(["switch", "-q", name]);
    run(c)?;
    Ok(format!("Switched to branch {name}"))
}

pub fn rename_branch(dir: &Path, old: &str, new: &str) -> Result<String, String> {
    let new = check_name(dir, new, false)?;
    let mut c = git(dir);
    c.args(["branch", "-m", old, &new]);
    run(c)?;
    Ok(format!("Renamed branch {old} to {new}"))
}

/// The error text git gives for a branch whose commits are on no other
/// branch (`delete_branch` without `force`).
pub fn is_unmerged_error(e: &str) -> bool {
    e.contains("not fully merged")
}

/// Delete a branch. Without `force`, git refuses when its commits would be
/// lost ([`is_unmerged_error`]).
pub fn delete_branch(dir: &Path, name: &str, force: bool) -> Result<String, String> {
    let mut c = git(dir);
    c.args(["branch", if force { "-D" } else { "-d" }, name]);
    run(c)?;
    Ok(format!("Deleted branch {name}"))
}

/// Merge `name` into the current branch. The current work is committed
/// first; if the branches change the same lines, the merge is undone and
/// nothing changes.
pub fn merge(dir: &Path, name: &str) -> Result<String, String> {
    commit_all(dir, &format!("Snapshot before merging {name}"))?;
    let before = head_short(dir)?;
    let mut c = git(dir);
    sign_args(&mut c, &signing());
    let mut c = with_identity(dir, c);
    c.args([
        "merge",
        "--no-edit",
        "-m",
        &format!("Merge branch {name}"),
        name,
    ]);
    if let Err(e) = run(c) {
        if dir.join(".git/MERGE_HEAD").exists() {
            let mut c = git(dir);
            c.args(["diff", "--name-only", "--diff-filter=U"]);
            let files: Vec<String> = run(c)
                .map(|o| text(o).lines().map(str::to_string).collect())
                .unwrap_or_default();
            let mut c = git(dir);
            c.args(["merge", "--abort"]);
            run(c)?;
            let which = if files.is_empty() {
                String::new()
            } else {
                format!(" ({})", files.join(", "))
            };
            return Err(format!(
                "{name} and the current branch change the same lines{which}. The merge was undone; nothing changed."
            ));
        }
        return Err(explain(e));
    }
    if head_short(dir)? == before {
        Ok(format!("Already up to date with {name}"))
    } else {
        Ok(format!("Merged {name}"))
    }
}

/// Tag `target` (a commit or `HEAD`). With a message, or when signing, the
/// tag is annotated (and then signed).
pub fn create_tag(
    dir: &Path,
    name: &str,
    target: &str,
    message: &str,
    sign: &Signing,
) -> Result<String, String> {
    let name = check_name(dir, name, true)?;
    let message = message.trim();
    let mut c = git(dir);
    sign_args(&mut c, sign);
    let mut c = with_identity(dir, c);
    c.arg("tag");
    if sign.enabled {
        c.args(["-s", "-m", if message.is_empty() { &name } else { message }]);
    } else if !message.is_empty() {
        c.args(["-a", "-m", message]);
    }
    c.args([&name, target]);
    run(c).map_err(explain)?;
    Ok(format!(
        "Tagged {} as {name}{}",
        if target == "HEAD" {
            "the current version".to_string()
        } else {
            target.chars().take(7).collect()
        },
        if sign.enabled { " (signed)" } else { "" }
    ))
}

pub fn delete_tag(dir: &Path, name: &str) -> Result<String, String> {
    let mut c = git(dir);
    c.args(["tag", "-d", name]);
    run(c)?;
    Ok(format!("Deleted tag {name}"))
}

// ------------------------------------------------------------ signatures

/// A commit's GPG signature, as git reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    /// git's `%G?`: G good, U good with unknown trust, X/Y expired
    /// signature/key, R revoked key, B bad, E cannot be checked.
    pub status: char,
    pub signer: String,
    pub key: String,
}

impl Signature {
    pub fn is_good(&self) -> bool {
        matches!(self.status, 'G' | 'U')
    }

    /// One line for people.
    pub fn describe(&self) -> String {
        let who = if self.signer.is_empty() {
            String::new()
        } else {
            format!(" from {}", self.signer)
        };
        let key = if self.key.is_empty() {
            String::new()
        } else {
            format!(" (key {})", self.key)
        };
        match self.status {
            'G' => format!("Signed: good signature{who}{key}"),
            'U' => format!("Signed: good signature{who}{key}, key not marked as trusted"),
            'X' => format!("Signed{who}{key}; the signature has expired"),
            'Y' => format!("Signed{who}{key}; the key has expired"),
            'R' => format!("Signed{who}{key}; the key was revoked"),
            'B' => format!("Bad signature{who}{key}: the version was changed after signing"),
            _ => format!("Signed with a key this computer does not have{key}"),
        }
    }
}

/// The signature on `hash`, or `None` when it is not signed.
pub fn signature(dir: &Path, hash: &str, sign: &Signing) -> Result<Option<Signature>, String> {
    let mut c = git(dir);
    sign_args(
        &mut c,
        &Signing {
            enabled: false,
            ..sign.clone()
        },
    );
    c.args(["log", "-1", "--format=%G?%x1f%GS%x1f%GK", hash]);
    let out = text(run(c)?);
    let f: Vec<&str> = out.trim_end_matches('\n').split('\x1f').collect();
    let status = f.first().and_then(|s| s.chars().next()).unwrap_or('N');
    if status == 'N' {
        return Ok(None);
    }
    Ok(Some(Signature {
        status,
        signer: f.get(1).unwrap_or(&"").to_string(),
        key: f.get(2).unwrap_or(&"").to_string(),
    }))
}

/// A secret GPG key that can sign.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpgKey {
    pub fingerprint: String,
    /// "Name <email>"
    pub uid: String,
}

impl GpgKey {
    /// "Name <email> (last 16 of the fingerprint)"
    pub fn label(&self) -> String {
        let n = self.fingerprint.len();
        format!(
            "{} ({})",
            self.uid,
            &self.fingerprint[n.saturating_sub(16)..]
        )
    }
}

/// The secret keys GPG can sign with (not expired, revoked or disabled).
pub fn secret_keys(gnupg_home: Option<&Path>) -> Result<Vec<GpgKey>, String> {
    let mut c = Command::new("gpg");
    c.args([
        "--batch",
        "--list-secret-keys",
        "--with-colons",
        "--fixed-list-mode",
    ])
    .env("LC_ALL", "C")
    .stdin(Stdio::null());
    if let Some(h) = gnupg_home {
        c.env("GNUPGHOME", h);
    }
    let out = c.output().map_err(|e| format!("could not run gpg: {e}"))?;
    if !out.status.success() && out.stdout.is_empty() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(parse_secret_keys(&text(out)))
}

fn parse_secret_keys(listing: &str) -> Vec<GpgKey> {
    let mut keys: Vec<GpgKey> = Vec::new();
    // The key being read: usable, fingerprint, first user id.
    let mut cur: Option<(bool, String, String)> = None;
    let flush = |cur: &mut Option<(bool, String, String)>, keys: &mut Vec<GpgKey>| {
        if let Some((true, fpr, uid)) = cur.take()
            && !fpr.is_empty()
        {
            keys.push(GpgKey {
                fingerprint: fpr,
                uid,
            });
        }
    };
    for line in listing.lines() {
        let f: Vec<&str> = line.split(':').collect();
        match f.first() {
            Some(&"sec") => {
                flush(&mut cur, &mut keys);
                let validity = f.get(1).copied().unwrap_or("");
                let caps = f.get(11).copied().unwrap_or("");
                let usable = !matches!(validity, "e" | "r" | "d" | "i") && caps.contains('S');
                cur = Some((usable, String::new(), String::new()));
            }
            Some(&"fpr") => {
                if let Some((_, fpr, _)) = &mut cur
                    && fpr.is_empty()
                {
                    *fpr = f.get(9).copied().unwrap_or("").to_string();
                }
            }
            Some(&"uid") => {
                if let Some((_, _, uid)) = &mut cur
                    && uid.is_empty()
                    && !matches!(f.get(1).copied(), Some("r" | "e"))
                {
                    *uid = unescape_colons(f.get(9).copied().unwrap_or(""));
                }
            }
            _ => {}
        }
    }
    flush(&mut cur, &mut keys);
    keys
}

/// gpg's `--with-colons` escapes ":" and other bytes as `\xNN`.
fn unescape_colons(s: &str) -> String {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1] == b'x'
            && let Ok(v) = u8::from_str_radix(&s[i + 2..i + 4], 16)
        {
            out.push(v);
            i += 4;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// git's own `user.signingkey`, if set.
pub fn configured_signing_key() -> Option<String> {
    let out = Command::new("git")
        .args(["config", "--get", "user.signingkey"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let k = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !k.is_empty()).then_some(k)
}

#[cfg(test)]
mod ref_tests {
    use super::*;

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        init(d.path()).unwrap();
        std::fs::write(d.path().join("main.tex"), "line one\nline two\n").unwrap();
        commit_all(d.path(), "first").unwrap().unwrap();
        d
    }

    fn read(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("main.tex")).unwrap()
    }

    #[test]
    fn branches_create_switch_rename_delete() {
        let d = repo();
        let dir = d.path();
        let r = refs(dir).unwrap();
        assert_eq!(r.current.as_deref(), Some("main"));
        assert_eq!(r.branches.len(), 1);
        assert!(r.branches[0].current);
        assert_eq!(r.branches[0].subject, "first");

        // A new branch from here takes the current work along.
        std::fs::write(dir.join("main.tex"), "draft\n").unwrap();
        create_branch(dir, "draft", "HEAD", true).unwrap();
        assert_eq!(refs(dir).unwrap().current.as_deref(), Some("draft"));
        assert_eq!(read(dir), "draft\n");
        assert_eq!(log(dir, 1).unwrap()[0].subject, "first");
        commit_all(dir, "draft work").unwrap();
        // Switching commits unsaved work first, so it is never lost.
        std::fs::write(dir.join("main.tex"), "on draft\n").unwrap();
        switch_branch(dir, "main").unwrap();
        assert_eq!(read(dir), "line one\nline two\n");
        switch_branch(dir, "draft").unwrap();
        assert_eq!(read(dir), "on draft\n");
        assert_eq!(
            log(dir, 1).unwrap()[0].subject,
            "Snapshot before switching to main"
        );
        // A branch from an older version, switched to: the work is kept
        // on the branch it was made on.
        std::fs::write(dir.join("main.tex"), "unsaved\n").unwrap();
        let first = log(dir, 5).unwrap().last().unwrap().hash.clone();
        create_branch(dir, "from-first", &first, true).unwrap();
        assert_eq!(read(dir), "line one\nline two\n");
        switch_branch(dir, "draft").unwrap();
        assert_eq!(read(dir), "unsaved\n");
        delete_branch(dir, "from-first", false).unwrap();
        switch_branch(dir, "main").unwrap();

        // The history labels which commits the branches point at.
        let l = log(dir, 5).unwrap();
        assert!(l[0].refs.contains(&RefName::Branch("main".into())));
        let lg = {
            let mut c = git(dir);
            c.args(["log", "-1", "--format=%H", "draft"]);
            text(run(c).unwrap()).trim().to_string()
        };
        assert_ne!(l[0].hash, lg);

        // A branch at an older version without switching.
        let first = log(dir, 1).unwrap()[0].hash.clone();
        create_branch(dir, "old", &first, false).unwrap();
        assert_eq!(refs(dir).unwrap().current.as_deref(), Some("main"));
        rename_branch(dir, "old", "older").unwrap();
        let names: Vec<String> = refs(dir)
            .unwrap()
            .branches
            .into_iter()
            .map(|b| b.name)
            .collect();
        assert_eq!(names, ["main", "draft", "older"]);

        // Bad names are refused with git's rules.
        for bad in ["", "has space", "a..b", "-x", "x~1", "end.lock", "HEAD"] {
            assert!(create_branch(dir, bad, "HEAD", false).is_err(), "{bad:?}");
        }
        assert!(create_branch(dir, "main", "HEAD", false).is_err());

        // Deleting a branch whose commits are nowhere else needs force.
        let e = delete_branch(dir, "draft", false).unwrap_err();
        assert!(is_unmerged_error(&e), "{e}");
        delete_branch(dir, "draft", true).unwrap();
        delete_branch(dir, "older", false).unwrap();
        assert_eq!(refs(dir).unwrap().branches.len(), 1);
        // The current branch cannot be deleted.
        assert!(delete_branch(dir, "main", true).is_err());
    }

    #[test]
    fn merging_and_conflicts() {
        let d = repo();
        let dir = d.path();
        create_branch(dir, "feature", "HEAD", true).unwrap();
        std::fs::write(dir.join("main.tex"), "line one\nline two\nadded\n").unwrap();
        commit_all(dir, "add a line").unwrap();
        switch_branch(dir, "main").unwrap();
        std::fs::write(dir.join("other.tex"), "x").unwrap();
        commit_all(dir, "other file").unwrap();
        assert_eq!(merge(dir, "feature").unwrap(), "Merged feature");
        assert_eq!(read(dir), "line one\nline two\nadded\n");
        assert!(dir.join("other.tex").exists());
        assert_eq!(
            merge(dir, "feature").unwrap(),
            "Already up to date with feature"
        );

        // Both change the same line: the merge is undone.
        switch_branch(dir, "feature").unwrap();
        std::fs::write(dir.join("main.tex"), "FEATURE\nline two\nadded\n").unwrap();
        commit_all(dir, "feature edit").unwrap();
        switch_branch(dir, "main").unwrap();
        std::fs::write(dir.join("main.tex"), "MAIN\nline two\nadded\n").unwrap();
        let before = log(dir, 1).unwrap()[0].hash.clone();
        let e = merge(dir, "feature").unwrap_err();
        assert!(e.contains("main.tex") && e.contains("undone"), "{e}");
        assert!(!dir.join(".git/MERGE_HEAD").exists());
        assert_eq!(read(dir), "MAIN\nline two\nadded\n");
        // Only the snapshot of the work was added.
        let l = log(dir, 2).unwrap();
        assert_eq!(l[0].subject, "Snapshot before merging feature");
        assert_eq!(l[1].hash, before);
    }

    #[test]
    fn tags() {
        let d = repo();
        let dir = d.path();
        let none = Signing::default();
        let first = log(dir, 1).unwrap()[0].hash.clone();
        create_tag(dir, "v1", "HEAD", "", &none).unwrap();
        std::fs::write(dir.join("main.tex"), "changed\n").unwrap();
        commit_all(dir, "second").unwrap();
        create_tag(dir, "sent", "HEAD", "Sent to the supervisor", &none).unwrap();
        let r = refs(dir).unwrap();
        let v1 = r.tags.iter().find(|t| t.name == "v1").unwrap();
        assert_eq!(v1.commit, first);
        assert!(!v1.annotated);
        assert_eq!(v1.message, "first");
        let sent = r.tags.iter().find(|t| t.name == "sent").unwrap();
        assert!(sent.annotated);
        assert_eq!(sent.message, "Sent to the supervisor");
        assert_eq!(sent.short, log(dir, 1).unwrap()[0].hash[..7]);
        // Tags show up on their commits in the history.
        let l = log(dir, 5).unwrap();
        assert!(l[0].refs.contains(&RefName::Tag("sent".into())));
        assert!(l[1].refs.contains(&RefName::Tag("v1".into())));
        // Same name twice, and bad names, are refused.
        assert!(create_tag(dir, "v1", "HEAD", "", &none).is_err());
        assert!(create_tag(dir, "bad name", "HEAD", "", &none).is_err());
        delete_tag(dir, "v1").unwrap();
        assert_eq!(refs(dir).unwrap().tags.len(), 1);
        // A tag and a branch may share a name.
        create_branch(dir, "sent", "HEAD", false).unwrap();
        assert_eq!(refs(dir).unwrap().tags[0].name, "sent");
    }

    #[test]
    fn decorations_and_key_listing() {
        assert_eq!(
            parse_decorations("HEAD -> main, tag: v1.0, draft"),
            vec![
                RefName::Branch("main".into()),
                RefName::Tag("v1.0".into()),
                RefName::Branch("draft".into())
            ]
        );
        assert!(parse_decorations("").is_empty());
        let listing = "\
sec:u:255:22:AAAA1111BBBB2222:1700000000:::u:::scESC:::+:::23::0:
fpr:::::::::0123456789ABCDEF0123AAAA1111BBBB2222:
grp:::::::::ABC:
uid:u::::1700000000::HASH::Jane Doe <jane@example.com>:::::::::0:
uid:u::::1700000000::HASH::Jane Work <jane@work.example>:::::::::0:
ssb:u:255:18:CCCC:1700000000::::::e:::+:::23:
fpr:::::::::FFFFCCCC:
sec:e:255:22:DEAD:1600000000:1650000000::u:::scESC:::+:::23::0:
fpr:::::::::EXPIREDKEY:
uid:e::::1600000000::HASH::Old Key <old@example.com>:::::::::0:
sec:u:255:22:ENC:1700000000:::u:::eE:::+:::23::0:
fpr:::::::::ENCRYPTONLY:
uid:u::::1700000000::HASH::No Sign\\x3a Key <n@example.com>:::::::::0:
";
        let keys = parse_secret_keys(listing);
        assert_eq!(
            keys,
            vec![GpgKey {
                fingerprint: "0123456789ABCDEF0123AAAA1111BBBB2222".into(),
                uid: "Jane Doe <jane@example.com>".into(),
            }]
        );
        assert_eq!(
            keys[0].label(),
            "Jane Doe <jane@example.com> (0123AAAA1111BBBB2222)"[..]
                .replace("0123AAAA1111BBBB2222", "AAAA1111BBBB2222")
        );
        assert_eq!(unescape_colons("a\\x3ab"), "a:b");
    }

    /// Real signing with a throwaway key in its own GnuPG home.
    #[test]
    fn signed_commits_and_tags() {
        let gpg_ok = Command::new("gpg")
            .arg("--version")
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !gpg_ok {
            return;
        }
        // A short path: gpg-agent's socket path must stay short.
        let home = tempfile::Builder::new()
            .prefix("omx-gpg")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::set_permissions(
            home.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let st = Command::new("gpg")
            .env("GNUPGHOME", home.path())
            .args([
                "--batch",
                "--pinentry-mode",
                "loopback",
                "--passphrase",
                "",
                "--quick-gen-key",
                "OmaTeX Test <test@example.com>",
                "ed25519",
                "sign",
                "never",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
        let keys = secret_keys(Some(home.path())).unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].uid, "OmaTeX Test <test@example.com>");
        let sign = Signing {
            enabled: true,
            key: keys[0].fingerprint.clone(),
            gnupg_home: Some(home.path().to_path_buf()),
        };

        let d = tempfile::tempdir().unwrap();
        let dir = d.path();
        init(dir).unwrap();
        std::fs::write(dir.join("main.tex"), "x").unwrap();
        commit_all_with(dir, "signed", &sign).unwrap().unwrap();
        let head = log(dir, 1).unwrap()[0].hash.clone();
        let sig = signature(dir, &head, &sign).unwrap().expect("not signed");
        assert!(sig.is_good(), "{sig:?}");
        assert_eq!(sig.signer, "OmaTeX Test <test@example.com>");
        assert!(
            sig.describe()
                .starts_with("Signed: good signature from OmaTeX Test")
        );

        // Without signing, nothing is signed (even if git's config asks).
        std::fs::write(dir.join("main.tex"), "y").unwrap();
        commit_all_with(
            dir,
            "plain",
            &Signing {
                enabled: false,
                ..sign.clone()
            },
        )
        .unwrap()
        .unwrap();
        let head2 = log(dir, 1).unwrap()[0].hash.clone();
        assert_eq!(signature(dir, &head2, &sign).unwrap(), None);

        // A signed tag.
        create_tag(dir, "v1", &head, "", &sign).unwrap();
        let mut c = git(dir);
        c.args(["cat-file", "tag", "v1"]);
        let body = text(run(c).unwrap());
        assert!(body.contains("-----BEGIN PGP SIGNATURE-----"), "{body}");
        assert!(refs(dir).unwrap().tags[0].annotated);

        // A key gpg does not have makes a clear error, and no commit.
        std::fs::write(dir.join("main.tex"), "z").unwrap();
        let bad = Signing {
            key: "0000000000000000DEADBEEF".into(),
            ..sign.clone()
        };
        let e = commit_all_with(dir, "nope", &bad).unwrap_err();
        assert!(e.starts_with("GPG could not sign"), "{e}");
        assert_eq!(log(dir, 1).unwrap()[0].hash, head2);

        let _ = Command::new("gpgconf")
            .env("GNUPGHOME", home.path())
            .args(["--kill", "gpg-agent"])
            .status();
    }
}
