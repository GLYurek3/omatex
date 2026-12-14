//! Tab completion for LaTeX source.
//!
//! [`context`] looks at the text before the cursor and decides what is
//! being typed: a command (`\sec`), an environment name (`\begin{ite`), a
//! label (`\ref{fig:`), a citation key (`\cite{knu`), a file
//! (`\includegraphics{fig`), a package, or a plain word. [`candidates`] then
//! lists the matching completions from built-in lists, the open buffer and
//! the [`ProjectIndex`] of the whole project.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use super::buffer::Buffer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// `\input`, `\include`, `\subfile`: .tex files, named without extension.
    Tex,
    /// `\includegraphics`: images and PDFs.
    Image,
    /// `\bibliography`: .bib files without extension.
    BibNoExt,
    /// `\addbibresource`: .bib files with extension.
    Bib,
    /// `\lstinputlisting`, `\verbatiminput`: any file.
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Command,
    /// Environment name; `true` after `\begin{`, `false` after `\end{`.
    Env(bool),
    Ref,
    Cite,
    File(FileKind),
    Package,
    Class,
    Word,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    pub kind: Kind,
    /// Column where the text being completed starts.
    pub start: usize,
    /// The text from `start` to the cursor.
    pub prefix: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// What replaces the prefix (for commands, including the backslash).
    pub text: String,
    /// Shown dimmed next to the item (a citation title, a label's file...).
    pub detail: String,
    /// A command that takes one argument: accepting it adds `{}`.
    pub arg: bool,
}

/// Labels, citation keys, files and definitions found in a project.
#[derive(Clone, Debug, Default)]
pub struct ProjectIndex {
    /// (label, "file:line")
    pub labels: Vec<(String, String)>,
    /// (key, title or entry type)
    pub cites: Vec<(String, String)>,
    /// References in the personal library: (key, "library · title").
    pub library: Vec<(String, String)>,
    /// What `\cite{` searches in (authors, title, year...) by key, for
    /// the project's entries and the library's.
    pub cite_search: HashMap<String, String>,
    /// Project files, relative to the project root, with `/` separators.
    pub files: Vec<String>,
    /// Commands defined with \newcommand and friends (with the backslash).
    pub commands: Vec<String>,
    /// Environments defined with \newenvironment and friends.
    pub envs: Vec<String>,
}

const MAX_FILES: usize = 5000;
const MAX_READ: u64 = 2 * 1024 * 1024;

impl ProjectIndex {
    /// Scan a project folder. Hidden folders (such as `.git`) are skipped.
    pub fn scan(root: &Path) -> Self {
        let mut ix = ProjectIndex::default();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in rd.flatten() {
                let path = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    stack.push(path);
                    continue;
                }
                if !ft.is_file() || ix.files.len() >= MAX_FILES {
                    continue;
                }
                let Ok(rel) = path.strip_prefix(root) else {
                    continue;
                };
                let rel = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                let ext = ext_of(&rel);
                let small = e.metadata().is_ok_and(|m| m.len() <= MAX_READ);
                if small && matches!(ext.as_str(), "tex" | "sty" | "cls" | "ltx") {
                    if let Ok(text) = std::fs::read_to_string(&path) {
                        ix.add_tex(&rel, &text);
                    }
                } else if small
                    && ext == "bib"
                    && let Ok(text) = std::fs::read_to_string(&path)
                {
                    ix.add_bib(&text);
                }
                ix.files.push(rel);
            }
        }
        ix.files.sort();
        ix.labels.sort();
        ix.labels.dedup_by(|a, b| a.0 == b.0);
        ix.cites.sort();
        ix.cites.dedup_by(|a, b| a.0 == b.0);
        ix.commands.sort();
        ix.commands.dedup();
        ix.envs.sort();
        ix.envs.dedup();
        ix
    }

    /// Collect labels and definitions from TeX source.
    pub fn add_tex(&mut self, file: &str, text: &str) {
        for (i, line) in text.lines().enumerate() {
            let code = strip_comment(line);
            for arg in args_of(code, "label") {
                self.labels.push((arg, format!("{file}:{}", i + 1)));
            }
            for def in definitions(code) {
                match def {
                    Def::Command(c) => self.commands.push(c),
                    Def::Env(e) => self.envs.push(e),
                }
            }
        }
    }

    /// Collect entry keys from a .bib file, with the title when there is one.
    pub fn add_bib(&mut self, text: &str) {
        for l in crate::bib::parse(text).entries {
            let e = l.entry;
            let title = e.title();
            let detail = if title.is_empty() {
                e.kind.clone()
            } else {
                title
            };
            self.cite_search.insert(e.key.clone(), e.haystack());
            self.cites.push((e.key, detail));
        }
    }

    /// The personal library's references, offered after the project's.
    pub fn set_library(&mut self, entries: &[crate::bib::Entry]) {
        self.library.clear();
        let project: HashSet<&str> = self.cites.iter().map(|c| c.0.as_str()).collect();
        let mut search = Vec::new();
        for e in entries {
            if project.contains(e.key.as_str()) {
                continue;
            }
            let who = e.authors_short();
            let what = match (who.is_empty(), e.year().is_empty()) {
                (false, false) => format!("{who} {} · {}", e.year(), e.title()),
                (false, true) => format!("{who} · {}", e.title()),
                _ => e.title(),
            };
            self.library
                .push((e.key.clone(), format!("library · {what}")));
            search.push((e.key.clone(), e.haystack()));
        }
        // Only the project's own entries keep their search text.
        let project_keys: HashSet<String> = self.cites.iter().map(|c| c.0.clone()).collect();
        self.cite_search.retain(|k, _| project_keys.contains(k));
        self.cite_search.extend(search);
    }
}

fn ext_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_letter(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '@'
}

/// A line without its `%` comment.
pub(crate) fn strip_comment(line: &str) -> &str {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut backslashes = 0;
    for &(i, c) in &chars {
        if c == '%' && backslashes % 2 == 0 {
            return &line[..i];
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
    }
    line
}

/// The braced arguments of every `\name{...}` on a line (no nesting).
fn args_of(code: &str, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let pat = format!("\\{name}");
    let mut from = 0;
    while let Some(p) = code[from..].find(&pat) {
        let after = from + p + pat.len();
        from = after;
        let rest = &code[after..];
        // `\labelfoo` is another command.
        if rest.starts_with(is_letter) {
            continue;
        }
        let rest = rest.trim_start();
        if let Some(body) = rest.strip_prefix('{')
            && let Some(end) = body.find('}')
        {
            let arg = body[..end].trim();
            if !arg.is_empty() {
                out.push(arg.to_string());
            }
        }
    }
    out
}

enum Def {
    Command(String),
    Env(String),
}

/// Commands and environments defined on a line.
fn definitions(code: &str) -> Vec<Def> {
    static CMD: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"\\(?:(?:re)?newcommand\*?|providecommand\*?|DeclareRobustCommand\*?|DeclareMathOperator\*?|(?:New|Renew|Provide|Declare)DocumentCommand|newcommandx|def|gdef|edef|xdef|let)\s*\{?\s*(\\[A-Za-z@]+)",
        )
        .unwrap()
    });
    static ENV: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"\\(?:(?:re)?newenvironment\*?|(?:New|Renew|Provide|Declare)DocumentEnvironment|newtheorem\*?|declaretheorem|newtcolorbox|newtcbtheorem|newmdenv|lstnewenvironment|DefineVerbatimEnvironment|NewEnviron|newlist|DeclareFloatingEnvironment|newfloat)\s*(?:\[[^\]]*\]\s*)?\{([^}\\]+)\}",
        )
        .unwrap()
    });
    let mut out: Vec<Def> = CMD
        .captures_iter(code)
        .map(|c| Def::Command(c[1].to_string()))
        .collect();
    out.extend(
        ENV.captures_iter(code)
            .map(|c| Def::Env(c[1].trim().to_string())),
    );
    out
}

// ---------------------------------------------------------------- context

/// What is being typed just before column `col` of `line`?
pub fn context(line: &[char], col: usize) -> Option<Context> {
    let col = col.min(line.len());
    let before = &line[..col];
    let text = |a: usize| before[a..].iter().collect::<String>();
    if in_comment(before) {
        return word_context(before);
    }

    // A command: `\` followed by letters (possibly none yet).
    let mut s = col;
    while s > 0 && is_letter(before[s - 1]) {
        s -= 1;
    }
    if s > 0 && before[s - 1] == '\\' && !crate::editor::pairs::escaped(before, s - 1) {
        return Some(Context {
            kind: Kind::Command,
            start: s - 1,
            prefix: text(s - 1),
        });
    }

    // An argument: find the `{` that is still open before the cursor.
    if let Some(ctx) = arg_context(before) {
        return Some(ctx);
    }
    word_context(before)
}

fn in_comment(before: &[char]) -> bool {
    (0..before.len()).any(|i| before[i] == '%' && !crate::editor::pairs::escaped(before, i))
}

fn word_context(before: &[char]) -> Option<Context> {
    let col = before.len();
    let mut s = col;
    while s > 0 && before[s - 1].is_alphanumeric() {
        s -= 1;
    }
    // Words start with a letter, are not part of a command, and need two
    // typed letters before completing.
    let ok = col - s >= 2
        && before[s].is_alphabetic()
        && (s == 0 || (before[s - 1] != '\\' && before[s - 1] != '@'));
    ok.then(|| Context {
        kind: Kind::Word,
        start: s,
        prefix: before[s..].iter().collect(),
    })
}

fn arg_context(before: &[char]) -> Option<Context> {
    let col = before.len();
    // Walk back to the unclosed `{` of the current argument.
    let mut i = col;
    while i > 0 && !matches!(before[i - 1], '{' | '}' | '\\' | '$' | '%') {
        i -= 1;
    }
    if i == 0 || before[i - 1] != '{' || crate::editor::pairs::escaped(before, i - 1) {
        return None;
    }
    let open = i - 1;
    // Before the `{`: optional `[...]` groups, a `*`, then `\name`.
    let mut j = open;
    loop {
        while j > 0 && before[j - 1] == ' ' {
            j -= 1;
        }
        if j > 0 && before[j - 1] == ']' {
            let mut k = j - 1;
            while k > 0 && before[k - 1] != '[' {
                k -= 1;
            }
            if k == 0 {
                return None;
            }
            j = k - 1;
            continue;
        }
        if j > 0 && before[j - 1] == '*' {
            j -= 1;
        }
        break;
    }
    // `\mintinline{lang}{` and `\inputminted{lang}{`: skip one group.
    let mut name_end = j;
    let mut s = name_end;
    while s > 0 && is_letter(before[s - 1]) {
        s -= 1;
    }
    if s == name_end && name_end > 0 && before[name_end - 1] == '}' {
        let mut k = name_end - 1;
        while k > 0 && before[k - 1] != '{' {
            k -= 1;
        }
        if k == 0 {
            return None;
        }
        name_end = k - 1;
        s = name_end;
        while s > 0 && is_letter(before[s - 1]) {
            s -= 1;
        }
        let name: String = before[s..name_end].iter().collect();
        if name != "inputminted" {
            return None;
        }
    }
    if s == 0 || before[s - 1] != '\\' || s == name_end {
        return None;
    }
    let name: String = before[s..name_end].iter().collect();
    let arg: String = before[open + 1..].iter().collect();
    let kind = match name.as_str() {
        "begin" => Kind::Env(true),
        "end" => Kind::Env(false),
        "ref" | "eqref" | "pageref" | "autoref" | "Autoref" | "cref" | "Cref" | "crefrange"
        | "Crefrange" | "cpageref" | "Cpageref" | "nameref" | "Nameref" | "vref" | "Vref"
        | "vpageref" | "labelcref" | "labelcpageref" | "subref" | "zcref" | "zref" => Kind::Ref,
        "input" | "include" | "subfile" | "includeonly" | "subimport" | "import" => {
            Kind::File(FileKind::Tex)
        }
        "includegraphics" | "includesvg" | "includepdf" => Kind::File(FileKind::Image),
        "bibliography" => Kind::File(FileKind::BibNoExt),
        "addbibresource" | "addglobalbib" => Kind::File(FileKind::Bib),
        "lstinputlisting" | "verbatiminput" | "VerbatimInput" | "inputminted" => {
            Kind::File(FileKind::Any)
        }
        "usepackage" | "RequirePackage" => Kind::Package,
        "documentclass" => Kind::Class,
        n if n.to_ascii_lowercase().contains("cite") => Kind::Cite,
        _ => return None,
    };
    // Several keys separated by commas: complete the last one.
    let multi = matches!(
        kind,
        Kind::Cite | Kind::Ref | Kind::Package | Kind::File(FileKind::BibNoExt)
    );
    let mut start = open + 1;
    if multi && let Some(p) = arg.rfind(',') {
        start = open + 1 + arg[..p].chars().count() + 1;
    }
    while start < col && before[start] == ' ' {
        start += 1;
    }
    let prefix: String = before[start..].iter().collect();
    // Keys and paths never contain spaces (citations may: `\cite{knuth
    // 1984` searches the references for both words).
    if prefix.contains(' ') && kind != Kind::Cite {
        return None;
    }
    Some(Context {
        kind,
        start,
        prefix,
    })
}

// ---------------------------------------------------------------- candidates

/// Built-in commands, most common first. `{}` marks a single argument.
const COMMANDS: &str = "
section{} subsection{} subsubsection{} paragraph{} subparagraph{} chapter{} part{}
section* subsection* subsubsection* chapter*
textbf{} textit{} emph{} underline{} texttt{} textsc{} textsf{} textrm{} textsl{} textup{} textmd{} textnormal{}
label{} ref{} eqref{} pageref{} autoref{} cref{} Cref{} nameref{} cite{} citep{} citet{} parencite{} textcite{} autocite{} footcite{} nocite{} citeauthor{} citeyear{}
begin{} end{} item
includegraphics{} input{} include{} usepackage{} documentclass{} bibliography{} bibliographystyle{} addbibresource{} printbibliography
caption{} centering footnote{} footnotemark footnotetext{} url{} href{} hyperref
title{} author{} date{} maketitle tableofcontents listoffigures listoftables appendix today thanks{}
newcommand{} renewcommand{} providecommand{} newenvironment{} renewenvironment{} DeclareMathOperator{} newtheorem{} def let
frac{} dfrac{} tfrac{} sqrt{} sum prod int iint iiint oint lim limsup liminf sup inf max min arg det exp log ln sin cos tan sec csc cot arcsin arccos arctan sinh cosh tanh
alpha beta gamma delta epsilon varepsilon zeta eta theta vartheta iota kappa lambda mu nu xi pi varpi rho varrho sigma varsigma tau upsilon phi varphi chi psi omega
Gamma Delta Theta Lambda Xi Pi Sigma Upsilon Phi Psi Omega
mathbb{} mathcal{} mathbf{} mathrm{} mathit{} mathsf{} mathtt{} mathfrak{} mathscr{} boldsymbol{} bm{} operatorname{} text{} textrm{}
left right big Big bigg Bigg bigl bigr Bigl Bigr middle
cdot cdots ldots dots vdots ddots times div pm mp ast star circ bullet oplus otimes odot
leq geq le ge neq ne approx equiv sim simeq cong propto ll gg prec succ preceq succeq
in notin ni subset subseteq supset supseteq cup cap setminus emptyset varnothing forall exists nexists neg land lor lnot
to rightarrow leftarrow Rightarrow Leftarrow leftrightarrow Leftrightarrow implies iff mapsto longrightarrow longmapsto uparrow downarrow
infty partial nabla hbar ell Re Im aleph prime angle perp parallel mid nmid
hat{} bar{} tilde{} vec{} dot{} ddot{} check{} breve{} acute{} grave{} widehat{} widetilde{} overline{} underline{} overbrace{} underbrace{} overrightarrow{} overset{} underset{} stackrel{} xrightarrow{} xleftarrow{} binom{} dbinom{} tbinom{} pmod{} bmod
quad qquad hspace{} vspace{} hfill vfill smallskip medskip bigskip newline linebreak pagebreak newpage clearpage cleardoublepage noindent indent par
small footnotesize scriptsize tiny large Large LARGE huge Huge normalsize
bfseries itshape ttfamily sffamily rmfamily scshape mdseries upshape normalfont em
hline cline{} toprule midrule bottomrule cmidrule{} multicolumn{} multirow{} tabularnewline arraystretch
textwidth linewidth columnwidth textheight paperwidth paperheight baselineskip parindent parskip
setlength{} addtolength{} setcounter{} addtocounter{} newcounter{} stepcounter{} refstepcounter{} value{} the
color{} textcolor{} colorbox{} fcolorbox{} definecolor{} pagecolor{}
mbox{} makebox{} fbox{} framebox{} parbox{} raisebox{} scalebox{} resizebox{} rotatebox{} phantom{} hphantom{} vphantom{}
pagestyle{} thispagestyle{} pagenumbering{} markboth{} markright{}
geometry{} hypersetup{} graphicspath{} DeclareGraphicsExtensions{} lstset{} lstinline usetikzlibrary{} tikz draw node fill path coordinate foreach
frametitle{} framesubtitle{} titlepage pause onslide only{} uncover{} visible{} alert{} usetheme{} usecolortheme{} usefont{} institute{} subtitle{}
verb verb* lstinputlisting{} inputminted{} mintinline{}
ensuremath{} displaystyle textstyle scriptstyle limits nolimits tag{} notag nonumber intertext{} shortintertext{}
LaTeX TeX LaTeXe ldots textbackslash textasciitilde textasciicircum textbar textless textgreater copyright textregistered texttrademark S P dag ddag
enspace thinspace negthinspace nobreakspace
protect expandafter relax makeatletter makeatother ifthenelse{} IfFileExists{} InputIfFileExists{}
";

/// The environments used most, offered first after `\begin{`.
const COMMON_ENVS: &str = "
itemize enumerate figure table tabular equation equation* align align* center description
theorem lemma proof definition document minipage frame tikzpicture verbatim lstlisting
";

/// Built-in environments by kind; the kind is shown next to each.
const ENVIRONMENTS: &[(&str, &str)] = &[
    (
        "document",
        "document abstract titlepage appendix appendices subappendices thebibliography theindex refsection refsegment letter",
    ),
    (
        "list",
        "itemize enumerate description compactitem compactenum compactdesc inparaenum inparaitem asparaenum asparaitem list trivlist tasks questions parts subparts choices oneparchoices checkboxes oneparcheckboxes solution",
    ),
    (
        "float",
        "figure figure* table table* subfigure subtable wrapfigure wraptable sidewaysfigure sidewaystable SCfigure SCtable algorithm algorithm* listing floatrow",
    ),
    (
        "table",
        "tabular tabular* tabularx tabulary tabu longtable longtabu xltabular supertabular threeparttable tablenotes tabbing NiceTabular tblr longtblr",
    ),
    (
        "math",
        "equation equation* align align* gather gather* multline multline* flalign flalign* alignat alignat* eqnarray eqnarray* math displaymath subequations dmath dmath* dgroup dgroup* empheq IEEEeqnarray",
    ),
    (
        "in math",
        "split aligned alignedat gathered multlined cases cases* dcases dcases* rcases numcases subnumcases array subarray CD",
    ),
    (
        "matrix",
        "matrix pmatrix bmatrix Bmatrix vmatrix Vmatrix smallmatrix psmallmatrix bsmallmatrix vsmallmatrix matrix* pmatrix* bmatrix* Bmatrix* vmatrix* Vmatrix* NiceMatrix pNiceMatrix bNiceMatrix",
    ),
    (
        "theorem",
        "theorem lemma corollary proposition definition remark example proof claim conjecture exercise problem notation assumption hypothesis axiom fact observation note case question answer solution*",
    ),
    (
        "layout",
        "center flushleft flushright raggedright raggedleft minipage multicols multicols* landscape adjustbox spacing singlespace onehalfspace doublespace singlespacing small footnotesize scriptsize tiny normalsize large Large LARGE huge Huge",
    ),
    (
        "text",
        "quote quotation verse otherlanguage otherlanguage* hyphenrules framed shaded leftbar snugshade mdframed tcolorbox tcbraster todo",
    ),
    (
        "code",
        "verbatim verbatim* Verbatim Verbatim* BVerbatim LVerbatim alltt lstlisting minted comment filecontents filecontents* algorithmic algorithmicx algpseudocode",
    ),
    (
        "beamer",
        "frame block alertblock exampleblock columns column overprint overlayarea onlyenv actionenv itemize* uncoverenv visibleenv invisibleenv alertenv structureenv",
    ),
    (
        "drawing",
        "tikzpicture scope pgfpicture axis semilogxaxis semilogyaxis loglogaxis polaraxis groupplot tikzcd circuitikz forest picture pspicture",
    ),
];

/// Built-in environments: (name, kind), the most used first.
static BUILTIN_ENVS: LazyLock<Vec<(&'static str, &'static str)>> = LazyLock::new(|| {
    let kind_of = |name: &str| {
        ENVIRONMENTS
            .iter()
            .find(|(_, names)| names.split_whitespace().any(|n| n == name))
            .map_or("", |(k, _)| *k)
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for name in COMMON_ENVS.split_whitespace() {
        if seen.insert(name) {
            out.push((name, kind_of(name)));
        }
    }
    for (kind, names) in ENVIRONMENTS {
        for name in names.split_whitespace() {
            if seen.insert(name) {
                out.push((name, *kind));
            }
        }
    }
    out
});

/// Packages offered after `\usepackage{`.
const PACKAGES: &str = "
amsmath amssymb amsthm mathtools graphicx hyperref geometry xcolor tikz pgfplots booktabs array tabularx longtable multirow multicol
caption subcaption float wrapfig enumitem listings minted fancyhdr titlesec tocloft setspace parskip microtype babel csquotes
biblatex natbib cleveref varioref siunitx physics bm upgreek mathrsfs dsfont bbm esint cancel xparse etoolbox ifthen calc
inputenc fontenc fontspec unicode-math lmodern libertine newtxtext newtxmath mathpazo palatino times helvet courier
url footmisc appendix pdfpages standalone subfiles import todonotes comment verbatim fancyvrb lipsum blindtext
algorithm algorithmic algorithmicx algpseudocode algorithm2e tcolorbox mdframed framed xspace soul ulem
chemfig mhchem circuitikz forest qtree tikz-cd pgf adjustbox rotating pdflscape lscape threeparttable makecell diagbox
glossaries acro nomencl imakeidx makeidx index hologo metalogo
";

const CLASSES: &str = "article report book memoir beamer letter scrartcl scrreprt scrbook scrlttr2 amsart amsbook standalone moderncv revtex4-2 IEEEtran llncs acmart elsarticle tufte-handout exam";

static BUILTIN_COMMANDS: LazyLock<Vec<(String, bool)>> = LazyLock::new(|| {
    let mut seen = HashSet::new();
    COMMANDS
        .split_whitespace()
        .filter_map(|w| {
            let (name, arg) = match w.strip_suffix("{}") {
                Some(n) => (n, true),
                None => (w, false),
            };
            seen.insert(name.to_string())
                .then(|| (format!("\\{name}"), arg))
        })
        .collect()
});

/// What the first line of a new environment starts with: `\item ` in
/// lists, `\question ` in an exam's questions and so on.
pub fn first_entry(name: &str) -> &'static str {
    match name.trim_end_matches('*') {
        "itemize" | "enumerate" | "description" | "compactitem" | "compactenum" | "compactdesc"
        | "inparaenum" | "inparaitem" | "asparaenum" | "asparaitem" => "\\item ",
        "tasks" => "\\task ",
        "questions" => "\\question ",
        "parts" => "\\part ",
        "subparts" => "\\subpart ",
        "choices" | "oneparchoices" | "checkboxes" | "oneparcheckboxes" => "\\choice ",
        _ => "",
    }
}

/// Environments whose `\begin{...}` needs an argument right away, such as
/// the column specification of a table.
pub fn env_takes_arg(name: &str) -> bool {
    matches!(
        name,
        "tabular"
            | "tabular*"
            | "tabularx"
            | "tabulary"
            | "longtable"
            | "array"
            | "minipage"
            | "multicols"
            | "multicols*"
            | "alignat"
            | "alignat*"
            | "subfigure"
            | "subtable"
            | "wrapfigure"
            | "wraptable"
            | "thebibliography"
            | "column"
            | "xltabular"
            | "supertabular"
            | "tabu"
            | "longtabu"
            | "NiceTabular"
            | "tblr"
            | "longtblr"
            | "alignedat"
            | "subarray"
            | "numcases"
            | "subnumcases"
            | "IEEEeqnarray"
            | "empheq"
            | "otherlanguage"
            | "otherlanguage*"
            | "hyphenrules"
            | "letter"
            | "spacing"
            | "adjustbox"
            | "minted"
    )
}

/// The innermost environment opened before `line` and not closed yet.
pub fn open_env(buf: &Buffer, line: usize, col: usize) -> Option<String> {
    let mut stack: Vec<String> = Vec::new();
    for l in 0..=line.min(buf.last_line()) {
        let text: String = if l == line {
            buf.line(l)[..col.min(buf.line_len(l))].iter().collect()
        } else {
            buf.line_string(l)
        };
        let code = strip_comment(&text);
        let mut rest = code;
        while let Some(p) = rest.find(['\\']) {
            rest = &rest[p + 1..];
            let (begin, tail) = if let Some(t) = rest.strip_prefix("begin") {
                (true, t)
            } else if let Some(t) = rest.strip_prefix("end") {
                (false, t)
            } else {
                continue;
            };
            let tail = tail.trim_start();
            let Some(body) = tail.strip_prefix('{') else {
                continue;
            };
            let Some(e) = body.find('}') else { continue };
            let name = body[..e].trim().to_string();
            if begin {
                stack.push(name);
            } else if let Some(i) = stack.iter().rposition(|n| *n == name) {
                stack.truncate(i);
            }
        }
    }
    stack.pop()
}

/// How many `\begin{name}` and `\end{name}` the buffer has, ignoring
/// `skip_line` and comments.
pub fn count_env(buf: &Buffer, name: &str, skip_line: usize) -> (usize, usize) {
    let (b, e) = (format!("\\begin{{{name}}}"), format!("\\end{{{name}}}"));
    let (mut nb, mut ne) = (0, 0);
    for l in 0..buf.line_count() {
        if l == skip_line {
            continue;
        }
        let text = buf.line_string(l);
        let code = strip_comment(&text);
        nb += code.matches(&b).count();
        ne += code.matches(&e).count();
    }
    (nb, ne)
}

/// How well `text` matches what was typed: lower is better, None is no match.
fn match_class(text: &str, prefix: &str) -> Option<u8> {
    if text.starts_with(prefix) {
        return Some(0);
    }
    let (t, p) = (text.to_lowercase(), prefix.to_lowercase());
    if t.starts_with(&p) {
        return Some(1);
    }
    // Containing the typed text (after the backslash) also counts once a
    // few characters are typed: `\bold` finds `\boldsymbol` and `\mathbf`
    // does not, but `fig` finds `sec:fig-results`.
    let core = p.trim_start_matches('\\');
    (core.chars().count() >= 3 && t.contains(core)).then_some(2)
}

/// The completions for a context, best first.
pub fn candidates(ctx: &Context, buf: &Buffer, cursor_line: usize, ix: &ProjectIndex) -> Vec<Item> {
    // (text, detail, arg, rank)
    let mut pool: Vec<(String, String, bool, usize)> = Vec::new();
    // The open buffer may be newer than the files on disk.
    // (Only commands, environments and labels need it: scanning a long
    // buffer on every keystroke is not free.)
    let mut live = ProjectIndex::default();
    if matches!(ctx.kind, Kind::Command | Kind::Env(_) | Kind::Ref) {
        live.add_tex("", &buf.to_string());
    }

    match ctx.kind {
        Kind::Command => {
            for c in live.commands.iter().chain(&ix.commands) {
                pool.push((c.clone(), "defined here".into(), false, 0));
            }
            for (i, (c, arg)) in BUILTIN_COMMANDS.iter().enumerate() {
                pool.push((c.clone(), String::new(), *arg, 1 + i));
            }
        }
        Kind::Env(begin) => {
            if !begin && let Some(open) = open_env(buf, cursor_line, ctx.start) {
                pool.push((open, "open here".into(), false, 0));
            }
            for e in live.envs.iter().chain(&ix.envs) {
                pool.push((e.clone(), "defined here".into(), false, 1));
            }
            for (i, (e, kind)) in BUILTIN_ENVS.iter().enumerate() {
                pool.push((e.to_string(), kind.to_string(), false, 2 + i));
            }
        }
        Kind::Ref => {
            for (l, _) in &live.labels {
                pool.push((l.clone(), "this file".into(), false, 0));
            }
            for (l, at) in &ix.labels {
                pool.push((l.clone(), at.clone(), false, 1));
            }
        }
        Kind::Cite => {
            for (k, title) in &ix.cites {
                pool.push((k.clone(), title.clone(), false, 0));
            }
            // The library's references come after the project's (choosing
            // one copies it into the project).
            for (k, what) in &ix.library {
                pool.push((k.clone(), what.clone(), false, 1));
            }
            // `\bibitem{key}` in a thebibliography environment.
            for l in 0..buf.line_count() {
                for k in args_of(&buf.line_string(l), "bibitem") {
                    pool.push((k, "bibitem".into(), false, 0));
                }
            }
        }
        Kind::File(fk) => {
            for f in &ix.files {
                let ext = ext_of(f);
                let text = match fk {
                    FileKind::Tex if ext == "tex" => f.strip_suffix(".tex").unwrap().to_string(),
                    FileKind::Image
                        if matches!(
                            ext.as_str(),
                            "png"
                                | "jpg"
                                | "jpeg"
                                | "pdf"
                                | "eps"
                                | "svg"
                                | "gif"
                                | "bmp"
                                | "tif"
                                | "tiff"
                        ) =>
                    {
                        f.clone()
                    }
                    FileKind::BibNoExt if ext == "bib" => {
                        f.strip_suffix(".bib").unwrap().to_string()
                    }
                    FileKind::Bib if ext == "bib" => f.clone(),
                    FileKind::Any => f.clone(),
                    _ => continue,
                };
                pool.push((text, String::new(), false, 0));
            }
        }
        Kind::Package => {
            for (i, p) in PACKAGES.split_whitespace().enumerate() {
                pool.push((p.to_string(), String::new(), false, i));
            }
            for f in &ix.files {
                if let Some(p) = f.strip_suffix(".sty") {
                    pool.insert(0, (p.to_string(), "in project".into(), false, 0));
                }
            }
        }
        Kind::Class => {
            for (i, p) in CLASSES.split_whitespace().enumerate() {
                pool.push((p.to_string(), String::new(), false, i));
            }
            for f in &ix.files {
                if let Some(p) = f.strip_suffix(".cls") {
                    pool.insert(0, (p.to_string(), "in project".into(), false, 0));
                }
            }
        }
        Kind::Word => {
            // Words of the buffer, most frequent first.
            let mut freq: HashMap<String, usize> = HashMap::new();
            for l in 0..buf.line_count() {
                let line = buf.line(l);
                let mut i = 0;
                while i < line.len() {
                    if line[i].is_alphabetic() {
                        let s = i;
                        while i < line.len() && line[i].is_alphanumeric() {
                            i += 1;
                        }
                        let command = s > 0 && line[s - 1] == '\\';
                        if !command && i - s >= 3 {
                            *freq.entry(line[s..i].iter().collect()).or_default() += 1;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            let mut words: Vec<(String, usize)> = freq.into_iter().collect();
            words.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            for (i, (w, _)) in words.into_iter().enumerate() {
                // Only real completions: longer than what is typed, and
                // starting with it.
                if w.len() > ctx.prefix.len() && w.starts_with(&ctx.prefix) {
                    pool.push((w, String::new(), false, i));
                }
            }
        }
    }

    let mut seen = HashSet::new();
    let mut scored: Vec<(u8, usize, Item)> = Vec::new();
    for (text, detail, arg, rank) in pool {
        if !seen.insert(text.clone()) {
            continue;
        }
        // `\cite{knuth 1984` also finds references by author, title, year.
        let by_content = || {
            (ctx.kind == Kind::Cite && ctx.prefix.trim().chars().count() >= 2)
                .then(|| ix.cite_search.get(&text))
                .flatten()
                .filter(|h| crate::bib::matches(h, &ctx.prefix))
                .map(|_| 3)
        };
        let Some(class) = match_class(&text, &ctx.prefix).or_else(by_content) else {
            continue;
        };
        scored.push((class, rank, Item { text, detail, arg }));
    }
    scored.sort_by(|a, b| {
        (a.0, a.1)
            .cmp(&(b.0, b.1))
            .then_with(|| a.2.text.cmp(&b.2.text))
    });
    scored.into_iter().map(|(_, _, it)| it).take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(s: &str) -> Option<Context> {
        let line: Vec<char> = s.chars().collect();
        context(&line, line.len())
    }

    fn texts(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.text.as_str()).collect()
    }

    #[test]
    fn detects_contexts() {
        let c = ctx("Some \\sec").unwrap();
        assert_eq!(
            (c.kind, c.start, c.prefix.as_str()),
            (Kind::Command, 5, "\\sec")
        );
        assert_eq!(ctx("x \\").unwrap().prefix, "\\");
        let c = ctx("\\begin{ite").unwrap();
        assert_eq!((c.kind, c.prefix.as_str()), (Kind::Env(true), "ite"));
        assert_eq!(ctx("\\end{").unwrap().kind, Kind::Env(false));
        let c = ctx("see \\cref{fig:a, sec:b").unwrap();
        assert_eq!((c.kind, c.prefix.as_str()), (Kind::Ref, "sec:b"));
        let c = ctx("\\citep[p.~4][see]{knuth84,lam").unwrap();
        assert_eq!((c.kind, c.prefix.as_str()), (Kind::Cite, "lam"));
        let c = ctx("\\includegraphics[width=\\linewidth]{figures/pl").unwrap();
        assert_eq!(
            (c.kind, c.prefix.as_str()),
            (Kind::File(FileKind::Image), "figures/pl")
        );
        assert_eq!(ctx("\\usepackage[utf8]{inp").unwrap().kind, Kind::Package);
        assert_eq!(ctx("\\section*{Intr").unwrap().kind, Kind::Word);
        let c = ctx("plain wor").unwrap();
        assert_eq!((c.kind, c.prefix.as_str()), (Kind::Word, "wor"));
    }

    #[test]
    fn no_context_where_nothing_to_complete() {
        assert_eq!(ctx(""), None);
        assert_eq!(ctx("  "), None);
        assert_eq!(ctx("a "), None);
        assert_eq!(ctx("x"), None); // one letter is too short
        assert_eq!(ctx("\\\\"), None); // a line break, not a command
        assert_eq!(ctx("50\\%"), None);
        // Inside a comment only words complete.
        assert_eq!(ctx("% \\sec"), None);
        assert_eq!(ctx("% some wor").unwrap().kind, Kind::Word);
    }

    #[test]
    fn index_reads_labels_definitions_and_bib() {
        let mut ix = ProjectIndex::default();
        ix.add_tex(
            "main.tex",
            "\\label{sec:intro} % \\label{old}\n\\newcommand{\\R}{\\mathbb{R}}\n\\newcommand\\vect[1]{x}\n\\DeclareMathOperator*{\\argmax}{arg\\,max}\n\\newtheorem{thm}{Theorem}\n\\newenvironment{note}{}{}",
        );
        assert_eq!(
            ix.labels,
            vec![("sec:intro".to_string(), "main.tex:1".to_string())]
        );
        assert_eq!(ix.commands, vec!["\\R", "\\vect", "\\argmax"]);
        assert_eq!(ix.envs, vec!["thm", "note"]);
        ix.add_bib(
            "@Article{knuth84,\n  title = {Literate {P}rogramming},\n}\n@comment{x,\n@book{lamport94, author={L}}",
        );
        assert_eq!(
            ix.cites,
            vec![
                ("knuth84".to_string(), "Literate Programming".to_string()),
                ("lamport94".to_string(), "book".to_string())
            ]
        );
    }

    #[test]
    fn citations_come_from_the_project_and_the_library() {
        let mut ix = ProjectIndex::default();
        ix.add_bib("@article{knuth84, author={Knuth, Donald E.}, title={Literate Programming}, year={1984}}");
        let lib = crate::bib::parse(
            "@book{knuth84, title={Dup}}\n@book{goedel31, author={G{\\\"o}del, Kurt}, title={On Formally Undecidable Propositions}, year={1931}}",
        );
        let lib: Vec<_> = lib.entries.into_iter().map(|l| l.entry).collect();
        ix.set_library(&lib);
        // The project's knuth84 is not offered a second time.
        assert_eq!(ix.library.len(), 1);
        assert_eq!(
            ix.library[0].1,
            "library · Gödel 1931 · On Formally Undecidable Propositions"
        );
        let buf = Buffer::from_str("");
        let items = candidates(&ctx("\\cite{").unwrap(), &buf, 0, &ix);
        assert_eq!(texts(&items), ["knuth84", "goedel31"]);
        assert_eq!(items[0].detail, "Literate Programming");
        // By author, title words or year, accents or not.
        for q in ["godel", "undecidable 1931", "Gödel"] {
            let items = candidates(&ctx(&format!("\\cite{{{q}")).unwrap(), &buf, 0, &ix);
            assert_eq!(texts(&items), ["goedel31"], "{q}");
        }
        let items = candidates(&ctx("\\citep{a, literate").unwrap(), &buf, 0, &ix);
        assert_eq!(texts(&items), ["knuth84"]);
        // One letter is not a search.
        let items = candidates(&ctx("\\cite{d").unwrap(), &buf, 0, &ix);
        assert!(items.is_empty(), "{:?}", texts(&items));
    }

    #[test]
    fn candidates_rank_and_filter() {
        let buf =
            Buffer::from_str("\\newcommand{\\secret}{x}\n\\begin{itemize}\n\\begin{center}\n");
        let ix = ProjectIndex::default();
        let c = ctx("\\sec").unwrap();
        let items = candidates(&c, &buf, 0, &ix);
        assert_eq!(texts(&items)[..3], ["\\secret", "\\section", "\\section*"]);
        assert!(items[1].arg && !items[2].arg);
        // `\end{` offers the innermost open environment first.
        let c = ctx("\\end{").unwrap();
        let items = candidates(&c, &buf, 3, &ix);
        assert_eq!(items[0].text, "center");
        // Words from the buffer.
        let buf = Buffer::from_str("integration integral integral inte");
        let c = ctx("inte").unwrap();
        assert_eq!(
            texts(&candidates(&c, &buf, 0, &ix)),
            ["integral", "integration"]
        );
    }

    #[test]
    fn file_candidates_follow_the_command() {
        let ix = ProjectIndex {
            files: vec![
                "chapters/intro.tex".into(),
                "fig/plot.png".into(),
                "refs.bib".into(),
            ],
            ..Default::default()
        };
        let buf = Buffer::from_str("");
        let items = candidates(&ctx("\\include{").unwrap(), &buf, 0, &ix);
        assert_eq!(texts(&items), ["chapters/intro"]);
        let items = candidates(&ctx("\\includegraphics{").unwrap(), &buf, 0, &ix);
        assert_eq!(texts(&items), ["fig/plot.png"]);
        let items = candidates(&ctx("\\bibliography{").unwrap(), &buf, 0, &ix);
        assert_eq!(texts(&items), ["refs"]);
        let items = candidates(&ctx("\\addbibresource{").unwrap(), &buf, 0, &ix);
        assert_eq!(texts(&items), ["refs.bib"]);
    }

    #[test]
    fn scans_a_project_folder() {
        let dir = std::env::temp_dir().join(format!("omatex-ix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ch")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("ch/a.tex"), "\\label{eq:one}").unwrap();
        std::fs::write(dir.join("r.bib"), "@misc{k1,\n}").unwrap();
        std::fs::write(dir.join(".git/HEAD"), "x").unwrap();
        let ix = ProjectIndex::scan(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(ix.files, vec!["ch/a.tex", "r.bib"]);
        assert_eq!(ix.labels[0].0, "eq:one");
        assert_eq!(ix.labels[0].1, "ch/a.tex:1");
        assert_eq!(ix.cites[0].0, "k1");
    }
}
