//! Running LaTeX (through latexmk) and making sense of its log.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;

use crate::config::Engine;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warning,
    BadBox,
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub level: Level,
    /// Path relative to the project files directory, when known.
    pub file: Option<String>,
    pub line: Option<usize>,
    pub message: String,
    pub context: String,
}

#[derive(Clone, Debug, Default)]
pub struct CompileResult {
    pub pdf: Option<PathBuf>,
    pub entries: Vec<LogEntry>,
    pub raw_log: String,
    pub duration: Duration,
    pub stopped: bool,
    pub tool_missing: Option<String>,
}

impl CompileResult {
    pub fn count(&self, level: Level) -> usize {
        self.entries.iter().filter(|e| e.level == level).count()
    }
}

/// Handle used to stop a running compile.
#[derive(Clone, Default)]
pub struct StopHandle(
    Arc<Mutex<Option<Child>>>,
    Arc<std::sync::atomic::AtomicBool>,
);

impl StopHandle {
    pub fn stop(&self) {
        self.1.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut g) = self.0.lock()
            && let Some(child) = g.as_mut()
        {
            let _ = child.kill();
        }
    }
    fn stopped(&self) -> bool {
        self.1.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn tool_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(name).is_file()))
        .unwrap_or(false)
}

/// Create the sub-directories of `src` inside `build`, so `\include` of a
/// file in a sub-folder can write its .aux there.
fn mirror_dirs(src: &Path, build: &Path) {
    for entry in walkdir::WalkDir::new(src)
        .min_depth(1)
        .into_iter()
        .flatten()
    {
        if entry.file_type().is_dir()
            && let Ok(rel) = entry.path().strip_prefix(src)
        {
            if crate::util::is_git_path(rel) {
                continue;
            }
            let _ = std::fs::create_dir_all(build.join(rel));
        }
    }
}

fn base_command(cmd: &str, src: &Path) -> Command {
    let mut c = Command::new(cmd);
    c.current_dir(src)
        // Long log lines keep file names and messages intact.
        .env("max_print_line", "10000")
        .env("error_line", "254")
        .env("half_error_line", "238")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

fn wait(mut child: Child, stop: &StopHandle) -> String {
    use std::io::Read;
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let mut v = Vec::new();
            let _ = o.read_to_end(&mut v);
            s = String::from_utf8_lossy(&v).into_owned();
        }
        s
    });
    let t_err = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = err.as_mut() {
            let mut v = Vec::new();
            let _ = e.read_to_end(&mut v);
            s = String::from_utf8_lossy(&v).into_owned();
        }
        s
    });
    {
        let mut g = stop.0.lock().unwrap();
        *g = Some(child);
    }
    loop {
        let done = {
            let mut g = stop.0.lock().unwrap();
            match g.as_mut().map(|c| c.try_wait()) {
                Some(Ok(Some(_))) | None | Some(Err(_)) => true,
                Some(Ok(None)) => false,
            }
        };
        if done {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    stop.0.lock().unwrap().take();
    let mut s = t_out.join().unwrap_or_default();
    s.push_str(&t_err.join().unwrap_or_default());
    s
}

/// Compile `main` inside `src`, writing all output to `build`. Blocks.
pub fn run_blocking(
    src: &Path,
    build: &Path,
    main: &str,
    engine: Engine,
    stop: Option<StopHandle>,
) -> CompileResult {
    let started = Instant::now();
    let stop = stop.unwrap_or_default();
    let mut result = CompileResult::default();
    if let Err(e) = std::fs::create_dir_all(build) {
        result.raw_log = format!("Could not create build folder {}: {e}", build.display());
        return result;
    }
    mirror_dirs(src, build);
    let stem = Path::new(main)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("main")
        .to_string();
    // latexmk writes the outputs flat into -outdir regardless of where main lives.
    let pdf = build.join(format!("{stem}.pdf"));
    let log = build.join(format!("{stem}.log"));
    let main_dir = Path::new(main)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| src.join(p))
        .unwrap_or_else(|| src.to_path_buf());
    let main_name = Path::new(main)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(main)
        .to_string();

    let console;
    if tool_exists("latexmk") {
        let mut c = base_command("latexmk", &main_dir);
        c.arg(engine.latexmk_flag())
            .args([
                "-interaction=nonstopmode",
                "-file-line-error",
                "-synctex=1",
                "-f",
            ])
            .arg(format!("-outdir={}", build.display()))
            .arg(&main_name);
        match c.spawn() {
            Ok(child) => console = wait(child, &stop),
            Err(e) => {
                result.raw_log = format!("Failed to start latexmk: {e}");
                return result;
            }
        }
    } else if tool_exists(engine.binary()) {
        // Without latexmk run the engine twice so references resolve.
        let mut all = String::new();
        for _ in 0..2 {
            let mut c = base_command(engine.binary(), &main_dir);
            c.args(["-interaction=nonstopmode", "-file-line-error", "-synctex=1"])
                .arg(format!("-output-directory={}", build.display()))
                .arg(&main_name);
            match c.spawn() {
                Ok(child) => all.push_str(&wait(child, &stop)),
                Err(e) => {
                    result.raw_log = format!("Failed to start {}: {e}", engine.binary());
                    return result;
                }
            }
            if stop.stopped() {
                break;
            }
        }
        console = all;
    } else {
        result.tool_missing = Some(engine.binary().to_string());
        result.raw_log = format!(
            "Neither latexmk nor {} was found. Install TeX Live, for example:\n\n    omarchy pkg add texlive-basic texlive-latexextra texlive-fontsrecommended texlive-binextra",
            engine.binary()
        );
        result.duration = started.elapsed();
        return result;
    }

    result.stopped = stop.stopped();
    let log_text = std::fs::read(&log)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    result.entries = parse_log(&log_text, src, &main_dir);
    result.raw_log = if log_text.is_empty() {
        console
    } else {
        log_text
    };
    // Only report a PDF that this run produced or updated.
    if pdf.exists() {
        result.pdf = Some(pdf);
    }
    result.duration = started.elapsed();
    result
}

/// Normalize a path from the log to one relative to the project root.
fn rel_file(raw: &str, src: &Path, main_dir: &Path) -> Option<String> {
    let raw = raw.trim();
    let p = Path::new(raw);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        main_dir.join(p)
    };
    // Resolve "./" and ".." lexically.
    let mut norm = PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::ParentDir => {
                norm.pop();
            }
            std::path::Component::CurDir => {}
            other => norm.push(other),
        }
    }
    norm.strip_prefix(src)
        .ok()
        .map(|r| r.to_string_lossy().into_owned())
}

pub fn parse_log(log: &str, src: &Path, main_dir: &Path) -> Vec<LogEntry> {
    thread_local! {
        static FILE_LINE: Regex = Regex::new(r"^(.*?\.(?:tex|sty|cls|bib|ltx|def|cfg|clo|bbl|aux|toc)):(\d+): (.*)$").unwrap();
        static LATEX_WARN: Regex = Regex::new(r"^(?:LaTeX|Package (\S+)|Class (\S+)) Warning: (.*)$").unwrap();
        static ON_LINE: Regex = Regex::new(r"on input line (\d+)").unwrap();
        static BADBOX: Regex = Regex::new(r"^((?:Over|Under)full \\[hv]box .*?)(?: (?:in paragraph|in alignment|detected) at lines? (\d+)(?:--\d+)?)?$").unwrap();
        static BANG: Regex = Regex::new(r"^! (.*)$").unwrap();
        static LNUM: Regex = Regex::new(r"^l\.(\d+)").unwrap();
    }
    let lines: Vec<&str> = log.lines().collect();
    let mut out: Vec<LogEntry> = Vec::new();
    // A rough file stack from "(./file.tex" ... ")" for warning attribution.
    let mut stack: Vec<Option<String>> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let current_file = stack.iter().rev().flatten().next().cloned();

        if let Some(cap) = FILE_LINE.with(|r| r.captures(line)) {
            let file = rel_file(&cap[1], src, main_dir);
            let mut context = String::new();
            let mut j = i + 1;
            while j < lines.len() && j < i + 8 && !lines[j].trim().is_empty() {
                context.push_str(lines[j]);
                context.push('\n');
                j += 1;
            }
            out.push(LogEntry {
                level: Level::Error,
                file,
                line: cap[2].parse().ok(),
                message: cap[3].trim().to_string(),
                context: context.trim_end().to_string(),
            });
            i = j;
            continue;
        }
        if let Some(cap) = BANG.with(|r| r.captures(line)) {
            // Error without file:line prefix (e.g. emergency stop).
            let mut line_no = None;
            let mut context = String::new();
            let mut j = i + 1;
            while j < lines.len() && j < i + 8 {
                if let Some(c) = LNUM.with(|r| r.captures(lines[j])) {
                    line_no = c[1].parse().ok();
                }
                if lines[j].trim().is_empty() {
                    break;
                }
                context.push_str(lines[j]);
                context.push('\n');
                j += 1;
            }
            let msg = cap[1].trim().to_string();
            let dup = out
                .iter()
                .any(|e| e.level == Level::Error && e.message == msg && e.line == line_no);
            if !dup {
                out.push(LogEntry {
                    level: Level::Error,
                    file: current_file.clone(),
                    line: line_no,
                    message: msg,
                    context: context.trim_end().to_string(),
                });
            }
            i = j.max(i + 1);
            continue;
        }
        if let Some(cap) = LATEX_WARN.with(|r| r.captures(line)) {
            let mut msg = cap[3].to_string();
            // Continuation lines are indented to align with the message.
            let pkg_prefix = cap
                .get(1)
                .or(cap.get(2))
                .map(|m| format!("({})", m.as_str()));
            let mut j = i + 1;
            while j < lines.len()
                && j < i + 6
                && !lines[j].trim().is_empty()
                && (lines[j].starts_with("   ")
                    || pkg_prefix
                        .as_ref()
                        .is_some_and(|p| lines[j].starts_with(p.as_str())))
            {
                let t = lines[j].trim();
                let t = pkg_prefix
                    .as_ref()
                    .and_then(|p| t.strip_prefix(p.as_str()))
                    .unwrap_or(t)
                    .trim();
                msg.push(' ');
                msg.push_str(t);
                j += 1;
            }
            let line_no = ON_LINE.with(|r| r.captures(&msg).and_then(|c| c[1].parse().ok()));
            let prefix = cap
                .get(1)
                .or(cap.get(2))
                .map(|m| format!("{}: ", m.as_str()))
                .unwrap_or_default();
            out.push(LogEntry {
                level: Level::Warning,
                file: current_file.clone(),
                line: line_no,
                message: format!("{prefix}{}", msg.trim()),
                context: String::new(),
            });
            i = j;
            continue;
        }
        if let Some(cap) = BADBOX.with(|r| r.captures(line)) {
            out.push(LogEntry {
                level: Level::BadBox,
                file: current_file.clone(),
                line: cap.get(2).and_then(|m| m.as_str().parse().ok()),
                message: cap[1].to_string(),
                context: String::new(),
            });
            i += 1;
            continue;
        }

        // Update the file stack by scanning parentheses on this line.
        let chars: Vec<char> = line.chars().collect();
        let mut k = 0;
        while k < chars.len() {
            match chars[k] {
                '(' => {
                    let rest: String = chars[k + 1..].iter().collect();
                    let name: String = rest
                        .chars()
                        .take_while(|c| !c.is_whitespace() && *c != ')' && *c != '(')
                        .collect();
                    if name.starts_with("./") || name.starts_with('/') || name.ends_with(".tex") {
                        let rel = rel_file(&name, src, main_dir).filter(|r| r.ends_with(".tex"));
                        stack.push(rel);
                        k += name.chars().count();
                    } else {
                        stack.push(None);
                    }
                }
                ')' => {
                    stack.pop();
                }
                _ => {}
            }
            k += 1;
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_errors_and_warnings() {
        let src = Path::new("/p/files");
        let log = "This is pdfTeX\n(./main.tex\n(./chapters/a.tex\nLaTeX Warning: Reference `foo' on page 1 undefined on input line 7.\n)\n\
./main.tex:12: Undefined control sequence.\nl.12 \\foo\n\nOverfull \\hbox (3.0pt too wide) in paragraph at lines 20--21\n\
Package hyperref Warning: Token not allowed in a PDF string\n(hyperref)                removing `math shift' on input line 30.\n\n)";
        let e = parse_log(log, src, src);
        assert_eq!(e.len(), 4, "{e:#?}");
        assert_eq!(e[0].level, Level::Warning);
        assert_eq!(e[0].file.as_deref(), Some("chapters/a.tex"));
        assert_eq!(e[0].line, Some(7));
        assert_eq!(e[1].level, Level::Error);
        assert_eq!(e[1].file.as_deref(), Some("main.tex"));
        assert_eq!(e[1].line, Some(12));
        assert_eq!(e[1].message, "Undefined control sequence.");
        assert_eq!(e[2].level, Level::BadBox);
        assert_eq!(e[2].line, Some(20));
        assert_eq!(e[3].level, Level::Warning);
        assert_eq!(e[3].line, Some(30));
        assert!(e[3].message.starts_with("hyperref: Token not allowed"));
        assert_eq!(e[3].file.as_deref(), Some("main.tex"));
    }

    #[test]
    fn compiles_and_reports_error() {
        if !tool_exists("latexmk") {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("files");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("main.tex"), "\\documentclass{article}\n\\begin{document}\nHi\n\\include{sub/part}\n\\end{document}\n").unwrap();
        std::fs::write(src.join("sub/part.tex"), "Part \\nosuchmacro\n").unwrap();
        let r = run_blocking(
            &src,
            &d.path().join("build"),
            "main.tex",
            Engine::Pdflatex,
            None,
        );
        assert!(r.pdf.is_some(), "{}", r.raw_log);
        let err = r
            .entries
            .iter()
            .find(|e| e.level == Level::Error)
            .expect("an error");
        assert_eq!(err.file.as_deref(), Some("sub/part.tex"));
        assert_eq!(err.line, Some(1));
    }
}
