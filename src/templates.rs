//! Built-in project templates. User templates live on disk (see `project.rs`).

pub struct BuiltinTemplate {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub main_file: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

pub const BUILTINS: &[BuiltinTemplate] = &[
    BuiltinTemplate {
        id: "builtin-blank",
        name: "Blank Project",
        description: "A minimal article with a title and one section.",
        main_file: "main.tex",
        files: &[("main.tex", BLANK)],
    },
    BuiltinTemplate {
        id: "builtin-article",
        name: "Article",
        description: "Paper with abstract, sections, math, a figure-ready preamble and a BibTeX bibliography.",
        main_file: "main.tex",
        files: &[("main.tex", ARTICLE), ("references.bib", ARTICLE_BIB)],
    },
    BuiltinTemplate {
        id: "builtin-report",
        name: "Report / Thesis",
        description: "Multi-file report with front matter and one file per chapter.",
        main_file: "main.tex",
        files: &[
            ("main.tex", REPORT),
            ("chapters/introduction.tex", REPORT_INTRO),
            ("chapters/background.tex", REPORT_BACKGROUND),
            ("chapters/conclusion.tex", REPORT_CONCLUSION),
        ],
    },
    BuiltinTemplate {
        id: "builtin-beamer",
        name: "Presentation (Beamer)",
        description: "Slides with a title page, outline, columns and blocks.",
        main_file: "main.tex",
        files: &[("main.tex", BEAMER)],
    },
    BuiltinTemplate {
        id: "builtin-homework",
        name: "Homework / Problem Set",
        description: "Numbered problems with solution environments and amsmath.",
        main_file: "main.tex",
        files: &[("main.tex", HOMEWORK)],
    },
    BuiltinTemplate {
        id: "builtin-letter",
        name: "Letter",
        description: "A formal letter using the standard letter class.",
        main_file: "main.tex",
        files: &[("main.tex", LETTER)],
    },
    BuiltinTemplate {
        id: "builtin-cv",
        name: "Résumé / CV",
        description: "A clean one-page résumé built only from standard packages.",
        main_file: "main.tex",
        files: &[("main.tex", CV)],
    },
];

pub const GITIGNORE: &str = "# LaTeX build artifacts (OmaTeX compiles into a separate build folder)\n\
*.aux\n*.bbl\n*.bcf\n*.blg\n*.fdb_latexmk\n*.fls\n*.log\n*.out\n*.run.xml\n*.synctex.gz\n*.toc\n*.lof\n*.lot\n*.nav\n*.snm\n*.vrb\n";

const BLANK: &str = r"\documentclass{article}
\usepackage[utf8]{inputenc}
\usepackage[T1]{fontenc}

\title{Untitled}
\author{}
\date{\today}

\begin{document}

\maketitle

\section{Introduction}

Start writing here.

\end{document}
";

const ARTICLE: &str = r"\documentclass[11pt]{article}
\usepackage[utf8]{inputenc}
\usepackage[T1]{fontenc}
\usepackage[margin=1in]{geometry}
\usepackage{amsmath, amssymb}
\usepackage{graphicx}
\usepackage{booktabs}
\usepackage[hidelinks]{hyperref}

\title{An Article Title}
\author{Your Name}
\date{\today}

\begin{document}

\maketitle

\begin{abstract}
  A short summary of the article and its main results.
\end{abstract}

\section{Introduction}
\label{sec:intro}

Write the introduction here and cite related work~\cite{knuth1984}.

\section{Method}

Inline math such as $e^{i\pi} + 1 = 0$ and display math:
\begin{equation}
  \label{eq:gauss}
  \int_{-\infty}^{\infty} e^{-x^2}\,dx = \sqrt{\pi}.
\end{equation}
Equation~\eqref{eq:gauss} is referenced like this.

\begin{table}[h]
  \centering
  \begin{tabular}{lrr}
    \toprule
    Item & Value & Error \\
    \midrule
    A & 1.0 & 0.1 \\
    B & 2.5 & 0.2 \\
    \bottomrule
  \end{tabular}
  \caption{An example table.}
\end{table}

\section{Conclusion}

Summarize the findings from Section~\ref{sec:intro}.

\bibliographystyle{plain}
\bibliography{references}

\end{document}
";

const ARTICLE_BIB: &str = r"@book{knuth1984,
  author    = {Donald E. Knuth},
  title     = {The {\TeX}book},
  publisher = {Addison-Wesley},
  year      = {1984}
}
";

const REPORT: &str = r"\documentclass[12pt]{report}
\usepackage[utf8]{inputenc}
\usepackage[T1]{fontenc}
\usepackage[margin=1in]{geometry}
\usepackage{amsmath, amssymb}
\usepackage{graphicx}
\usepackage[hidelinks]{hyperref}

\title{Report Title}
\author{Your Name}
\date{\today}

\begin{document}

\maketitle

\begin{abstract}
  What this report is about, in one paragraph.
\end{abstract}

\tableofcontents

\include{chapters/introduction}
\include{chapters/background}
\include{chapters/conclusion}

\end{document}
";

const REPORT_INTRO: &str = r"\chapter{Introduction}
\label{chap:intro}

Each chapter lives in its own file under \texttt{chapters/}.
";

const REPORT_BACKGROUND: &str = r"\chapter{Background}

Related work and the necessary theory go here.

\section{Definitions}

\begin{itemize}
  \item First definition.
  \item Second definition.
\end{itemize}
";

const REPORT_CONCLUSION: &str = r"\chapter{Conclusion}

Wrap up what Chapter~\ref{chap:intro} set out to do.
";

const BEAMER: &str = r"\documentclass{beamer}
\usetheme{default}
\setbeamertemplate{navigation symbols}{}

\title{Presentation Title}
\author{Your Name}
\date{\today}

\begin{document}

\begin{frame}
  \titlepage
\end{frame}

\begin{frame}{Outline}
  \tableofcontents
\end{frame}

\section{Motivation}

\begin{frame}{Why this matters}
  \begin{itemize}
    \item<1-> First point
    \item<2-> Second point appears on click
    \item<3-> Third point
  \end{itemize}
\end{frame}

\section{Results}

\begin{frame}{Two columns}
  \begin{columns}
    \begin{column}{0.5\textwidth}
      Text on the left.
    \end{column}
    \begin{column}{0.5\textwidth}
      \begin{block}{A block}
        $E = mc^2$
      \end{block}
    \end{column}
  \end{columns}
\end{frame}

\end{document}
";

const HOMEWORK: &str = r"\documentclass[11pt]{article}
\usepackage[utf8]{inputenc}
\usepackage[T1]{fontenc}
\usepackage[margin=1in]{geometry}
\usepackage{amsmath, amssymb, amsthm}

\newtheorem{problem}{Problem}
\newenvironment{solution}{\begin{proof}[Solution]}{\end{proof}}

\title{Problem Set 1}
\author{Your Name}
\date{\today}

\begin{document}

\maketitle

\begin{problem}
  Show that $\sum_{k=1}^{n} k = \frac{n(n+1)}{2}$.
\end{problem}

\begin{solution}
  By induction on $n$. For $n = 1$ both sides equal $1$. Assume it holds for $n$; then
  \[
    \sum_{k=1}^{n+1} k = \frac{n(n+1)}{2} + (n+1) = \frac{(n+1)(n+2)}{2}.
  \]
\end{solution}

\begin{problem}
  State the next problem here.
\end{problem}

\begin{solution}
  Write the solution here.
\end{solution}

\end{document}
";

const LETTER: &str = r"\documentclass[11pt]{letter}
\usepackage[utf8]{inputenc}
\usepackage[T1]{fontenc}

\signature{Your Name}
\address{Your Street 1 \\ 1234 City \\ Country}

\begin{document}

\begin{letter}{Recipient Name \\ Their Street 2 \\ 5678 Town}

\opening{Dear Recipient,}

This is the body of the letter.

\closing{Kind regards,}

\end{letter}

\end{document}
";

const CV: &str = r"\documentclass[10pt]{article}
\usepackage[utf8]{inputenc}
\usepackage[T1]{fontenc}
\usepackage[margin=0.75in]{geometry}
\usepackage{enumitem}
\usepackage[hidelinks]{hyperref}
\usepackage{titlesec}

\pagestyle{empty}
\setlength{\parindent}{0pt}
\titleformat{\section}{\large\bfseries}{}{0pt}{}[\titlerule]
\titlespacing*{\section}{0pt}{12pt}{6pt}
\setlist[itemize]{leftmargin=*, nosep}

\newcommand{\entry}[4]{%
  \textbf{#1} \hfill #2 \\
  \textit{#3} \hfill \textit{#4} \par\smallskip}

\begin{document}

{\LARGE\bfseries Your Name}\\[4pt]
email@example.com \quad | \quad +00 000 000 \quad | \quad \href{https://example.com}{example.com}

\section{Experience}

\entry{Job Title}{2023 -- present}{Company}{City}
\begin{itemize}
  \item What you achieved, with numbers where possible.
  \item Another accomplishment.
\end{itemize}

\section{Education}

\entry{Degree, Field}{2019 -- 2023}{University}{City}

\section{Skills}

\begin{itemize}
  \item \textbf{Languages:} English, \dots
  \item \textbf{Tools:} \LaTeX, Git, \dots
\end{itemize}

\end{document}
";

#[cfg(test)]
mod tests {
    use super::*;

    /// Every built-in template must compile cleanly with the installed TeX.
    #[test]
    fn builtin_templates_compile() {
        if std::process::Command::new("latexmk")
            .arg("-v")
            .output()
            .is_err()
        {
            eprintln!("latexmk not installed; skipping");
            return;
        }
        for t in BUILTINS {
            let d = tempfile::tempdir().unwrap();
            let src = d.path().join("files");
            let build = d.path().join("build");
            for (path, content) in t.files {
                let p = src.join(path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, content).unwrap();
            }
            let res = crate::compile::run_blocking(
                &src,
                &build,
                t.main_file,
                crate::config::Engine::Pdflatex,
                None,
            );
            let errors: Vec<_> = res
                .entries
                .iter()
                .filter(|e| e.level == crate::compile::Level::Error)
                .collect();
            assert!(
                res.pdf.is_some(),
                "template {} produced no PDF:\n{}",
                t.id,
                res.raw_log
            );
            assert!(
                errors.is_empty(),
                "template {} has errors: {:?}",
                t.id,
                errors
            );
        }
    }
}
