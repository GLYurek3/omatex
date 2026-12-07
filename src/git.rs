//! Version history through the system `git`.

use std::path::Path;
use std::process::{Command, Output, Stdio};

#[derive(Clone, Debug)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub time: i64,
    pub author: String,
    pub subject: String,
}

fn git(dir: &Path) -> Command {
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

fn run(mut c: Command) -> Result<Output, String> {
    let out = c.output().map_err(|e| format!("could not run git: {e}"))?;
    if out.status.success() {
        Ok(out)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Fill in an identity when the user has not configured one, so commits work
/// out of the box without touching any git config.
fn with_identity(dir: &Path, mut c: Command) -> Command {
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
            let mut c = with_identity(dir, git(dir));
            c.args([
                "commit",
                "-q",
                "--no-verify",
                "--allow-empty",
                "-m",
                message,
            ]);
            run(c)?;
            return head_short(dir).map(Some);
        }
    }
    // Automatic commits get a subject naming what changed.
    let message = if message.starts_with("Auto-commit") && !message.contains(':') {
        format!("{message}: {}", staged_summary(dir))
    } else {
        message.to_string()
    };
    let mut c = with_identity(dir, git(dir));
    c.args(["commit", "-q", "--no-verify", "-m", &message]);
    run(c)?;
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

fn head_short(dir: &Path) -> Result<String, String> {
    let mut c = git(dir);
    c.args(["rev-parse", "--short", "HEAD"]);
    run(c).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

pub fn log(dir: &Path, limit: usize) -> Result<Vec<Commit>, String> {
    let mut c = git(dir);
    c.args([
        "log",
        &format!("-n{limit}"),
        "--format=%H%x1f%h%x1f%at%x1f%an%x1f%s%x1e",
    ]);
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
            })
        })
        .collect())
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
