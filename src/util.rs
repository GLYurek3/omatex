//! Small helpers shared across modules.

use std::io::Write;
use std::path::{Component, Path, PathBuf};

/// Write a file atomically (write to a temp file, then rename).
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(".{name}.omatex-tmp-{}", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    // Keep the original permissions when replacing a file.
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path)
}

/// Recursively copy a directory, skipping entries for which `skip` is true
/// (given the path relative to `src`).
pub fn copy_dir(src: &Path, dst: &Path, skip: &dyn Fn(&Path) -> bool) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in walkdir::WalkDir::new(src).min_depth(1).follow_links(false) {
        let entry = entry.map_err(std::io::Error::other)?;
        let rel = entry
            .path()
            .strip_prefix(src)
            .map_err(std::io::Error::other)?;
        if skip(rel) {
            continue;
        }
        let target = dst.join(rel);
        let ft = entry.file_type();
        if ft.is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if ft.is_file() {
            if let Some(p) = target.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::copy(entry.path(), &target)?;
        } else if ft.is_symlink()
            && let Ok(link) = std::fs::read_link(entry.path())
        {
            let _ = std::os::unix::fs::symlink(link, &target);
        }
    }
    Ok(())
}

/// True when `rel` lies inside the `.git` directory.
pub fn is_git_path(rel: &Path) -> bool {
    rel.components()
        .next()
        .is_some_and(|c| c.as_os_str() == ".git")
}

/// Validate a user-supplied relative path for a project file: no absolute
/// paths, no `..`, no `.git`.
pub fn safe_relative(input: &str) -> Option<PathBuf> {
    let input = input.trim().trim_start_matches("./");
    if input.is_empty() {
        return None;
    }
    let p = Path::new(input);
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() || is_git_path(&out) {
        return None;
    }
    Some(out)
}

/// Make a string safe to use as a file name.
pub fn sanitize_filename(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == '\0' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let s = s.trim().trim_matches('.').to_string();
    if s.is_empty() {
        "untitled".to_string()
    } else {
        s
    }
}

/// `dir/base.ext`, or `dir/base (1).ext`, ... whichever does not exist yet.
pub fn unique_path(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let base = sanitize_filename(base);
    let first = dir.join(format!("{base}.{ext}"));
    if !first.exists() {
        return first;
    }
    for i in 1.. {
        let p = dir.join(format!("{base} ({i}).{ext}"));
        if !p.exists() {
            return p;
        }
    }
    unreachable!()
}

/// Human friendly "3 minutes ago".
pub fn ago(ts: i64) -> String {
    let now = chrono::Utc::now().timestamp();
    let d = (now - ts).max(0);
    match d {
        0..=44 => "just now".to_string(),
        45..=89 => "a minute ago".to_string(),
        90..=3599 => format!("{} minutes ago", (d + 30) / 60),
        3600..=5399 => "an hour ago".to_string(),
        5400..=86399 => format!("{} hours ago", (d + 1800) / 3600),
        86400..=172799 => "yesterday".to_string(),
        _ => {
            if d < 30 * 86400 {
                format!("{} days ago", d / 86400)
            } else {
                local_date(ts)
            }
        }
    }
}

pub fn local_date(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%-d %b %Y").to_string())
        .unwrap_or_default()
}

pub fn local_datetime(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%-d %b %Y, %H:%M").to_string())
        .unwrap_or_default()
}

/// Open a path with the desktop's default application.
pub fn open_external(path: &Path) {
    let _ = std::process::Command::new("xdg-open")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

pub fn is_image(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp")
    )
}

/// Heuristic: a file is text when it decodes as UTF-8 and has no NUL bytes.
pub fn looks_textual(bytes: &[u8]) -> bool {
    !bytes.iter().take(8192).any(|b| *b == 0) && std::str::from_utf8(bytes).is_ok()
}

/// A number of days in words: "5 days", "3 weeks", "about 3 months",
/// "about 1.5 years".
pub fn days_in_words(days: u32) -> String {
    let plural = |n: f64, one: &str| {
        let n_s = if n.fract() == 0.0 {
            format!("{n:.0}")
        } else {
            format!("{n:.1}")
        };
        if n == 1.0 {
            format!("{n_s} {one}")
        } else {
            format!("{n_s} {one}s")
        }
    };
    let d = f64::from(days);
    if days < 14 {
        plural(d, "day")
    } else if days < 60 {
        if days % 7 == 0 {
            plural(d / 7.0, "week")
        } else {
            format!("about {}", plural((d / 7.0).round(), "week"))
        }
    } else if days < 365 {
        format!("about {}", plural((d / 30.44).round(), "month"))
    } else {
        format!("about {}", plural((d / 365.25 * 2.0).round() / 2.0, "year"))
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn days_in_words_reads_naturally() {
        use super::days_in_words as w;
        assert_eq!(w(1), "1 day");
        assert_eq!(w(10), "10 days");
        assert_eq!(w(14), "2 weeks");
        assert_eq!(w(30), "about 4 weeks");
        assert_eq!(w(60), "about 2 months");
        assert_eq!(w(90), "about 3 months");
        assert_eq!(w(180), "about 6 months");
        assert_eq!(w(365), "about 1 year");
        assert_eq!(w(548), "about 1.5 years");
        assert_eq!(w(3650), "about 10 years");
    }

    use super::*;

    #[test]
    fn safe_paths() {
        assert_eq!(safe_relative("a/b.tex"), Some(PathBuf::from("a/b.tex")));
        assert_eq!(safe_relative("./main.tex"), Some(PathBuf::from("main.tex")));
        assert_eq!(safe_relative("../x"), None);
        assert_eq!(safe_relative("/etc/passwd"), None);
        assert_eq!(safe_relative(".git/config"), None);
        assert_eq!(safe_relative(""), None);
    }

    #[test]
    fn unique_names() {
        let d = tempfile::tempdir().unwrap();
        let a = unique_path(d.path(), "My: paper", "zip");
        assert_eq!(a.file_name().unwrap(), "My: paper.zip");
        std::fs::write(&a, b"x").unwrap();
        let b = unique_path(d.path(), "My: paper", "zip");
        assert_eq!(b.file_name().unwrap(), "My: paper (1).zip");
        assert_eq!(sanitize_filename("a/b"), "a_b");
        assert_eq!(sanitize_filename("  .. "), "untitled");
    }
}

/// Whether a desktop portal file chooser answers on the session bus. When
/// it does, a closed dialog means the user cancelled, so no fallback
/// chooser should appear. Checked once per run.
/// Ask for one file with one of `exts` (the portal's chooser, zenity when
/// there is no portal). Blocks until the user chooses: call it from a
/// background thread.
pub fn pick_file(title: &str, filter: &str, exts: &[&str]) -> Option<PathBuf> {
    let zenity = Path::new("/usr/bin/zenity").exists();
    if file_portal_available() || !zenity {
        return rfd::FileDialog::new()
            .set_title(title)
            .add_filter(filter, exts)
            .pick_file();
    }
    let pattern: Vec<String> = exts.iter().map(|e| format!("*.{e}")).collect();
    std::process::Command::new("zenity")
        .arg("--file-selection")
        .arg(format!("--title={title}"))
        .arg(format!("--file-filter={filter} | {}", pattern.join(" ")))
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim_end_matches('\n')
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn file_portal_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        std::process::Command::new("busctl")
            .args([
                "--user",
                "--timeout=5",
                "introspect",
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.FileChooser",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}
