# OmaTeX

An offline, Overleaf-style LaTeX editor for [Omarchy](https://omarchy.org), written in Rust.

- **Projects home screen**: search, sort, tags, archive, trash, copies, and quick downloads (zip, PDF).
- **Import from zip**: bring in a project from Overleaf or anywhere else with **Import .zip**, or drop `.zip` files onto the home screen.
- **Templates**: seven built-in ones (blank, article, report/thesis, beamer, homework, letter, CV). You can save any project as your own template.
- **Project view**: file tree, a Vim editor and a live PDF preview with SyncTeX in both directions. Layouts as in Overleaf: split view, editor only, PDF only, or the PDF in a separate window.
- **Spell checking** in English: misspelled words get a red underline; right-click one (or `z=`) for suggestions. Commands, math, labels, citations and file names are not checked.
- **History in git**: every project is a git repository. Changes are committed automatically every minute (you can change this), plus snapshots before risky operations. You can browse diffs, restore a version or download any version.
- **Follows Omarchy live**: colours from the current theme (made with Lumon in mind), the Omarchy monospace font, text size and corner rounding. Switching themes restyles the open window immediately.

## Install

You need Rust, git, poppler and TeX Live with `latexmk`. On Omarchy:

```bash
sudo pacman -S --needed rust git poppler texlive-bin texlive-binextra texlive-latexrecommended texlive-latexextra texlive-fontsrecommended hunspell-en_us
```

`hunspell-en_us` is the English dictionary for spell checking. Everything else works without it.

Then build and install for your user. This writes `~/.local/bin/omatex`, a launcher entry and an icon, and needs no root:

```bash
./install.sh
```

OmaTeX then appears in the Omarchy app launcher. `./install.sh --uninstall` removes those three files and leaves your projects alone.

Command line:

```
omatex                 open the project list
omatex <project>       open a project by name or id
omatex --list          print all projects
```

## Working in a project

| | |
|---|---|
| Recompile | Happens automatically 1.5 s after you stop typing. Also `Ctrl+Enter`, `Ctrl+S` (save and compile), `:make`, or the **Recompile** button. The ▾ menu has a clean rebuild, stop, and the main-document setting. |
| Compiler | pdfLaTeX, XeLaTeX or LuaLaTeX per project, through `latexmk` (bibtex/biber are handled for you). |
| Errors | The ✖/⚠ counter opens the log. Click an entry to jump to the line. Lines with problems are marked in the editor gutter; hover the marker for the message. |
| Layout | The **Layout** menu, or `:layout split`, `:layout editor`, `:layout pdf`, `:layout window`. **Split view** puts the editor and PDF side by side. **Editor only** hides the PDF. **PDF only** hides the file tree and editor; use the Layout menu or double-click the PDF to get back. **PDF in a separate window** gives the PDF its own window (for a second monitor), with **Recompile**, **Show in PDF** and **Dock**; closing that window docks the PDF again. The choice is remembered. |
| Spelling | Misspelled words in `.tex` files get a red underline. Right-click one for suggestions. See [Spell checking](#spell-checking). |
| PDF → code | Double-click in the PDF. |
| Code → PDF | **Show in PDF**. |
| PDF zoom and pan | `Ctrl+scroll`, or **Fit** / **-** / **+**. Hold the middle mouse button and drag to move the page around. |
| Format | `Ctrl+Shift+F`, `:Format`, or **Format document** in the ▾ menu. Settings can also format on every save. See [Formatter](#formatter). |
| Files | **+ File**, **+ Folder**, **Upload**, or drag files onto the window. Right-click a file to rename, move, delete or set the main document. Renaming to a path such as `figures/plot.png` moves the file. |
| History | **History** lists every version by day. Select one to see its diff, then **Restore** it or **Download** it as a zip. A restore never loses anything: the current state is committed first. |
| Download | Project zip, the PDF, or "Save as template". Files go to `~/Downloads`. |

Everything is saved automatically (700 ms after the last edit) and committed when you leave a project or close the window.

## Vim

The editor uses its own Vim engine. It supports:

- **Modes:** normal, insert, replace, visual, visual-line and command-line, with counts, registers (`"a`–`"z`, `"0`, `"+`, `"_`) and the `.` repeat.
- **Motions:** `h j k l`, `w W b B e E ge`, `0 ^ $`, `gg G`, `f F t T ; ,`, `%`, `{ }`, `H M L`, `gj gk`, `/ ? n N * #`, and marks (`m`, `'`, `` ` ``).
- **Operators:** `d c y > < = g~ gu gU`, combined with any motion or text object. `=` re-indents (`==`, `gg=G`, or `=` in visual mode).
- **Text objects:** `iw aw iW aW`, quotes, brackets (`ib ab iB aB i[ a[`…), and two for LaTeX: `i$ a$` (inline math) and `ie ae` (the enclosing `\begin…\end` environment).
  - Bracket objects also reach forward on the current line, so `ci{` on `\section{Old}` changes the title.
- **Editing commands:** `x X s S D C Y r R ~ J gJ p P u Ctrl-r . i I a A o O v V gv`.
- **Scrolling:** `Ctrl-d/u/f/b/e/y`, `zz zt zb`.
- **Spelling:** `]s` and `[s` (next and previous misspelled word), `z=` (suggestions), `zg` (add the word to your dictionary).
- **Quitting:** `ZZ ZQ`.
- **Insert mode:** autoindent, plus `Ctrl-w`, `Ctrl-u`, `Ctrl-t` and `Ctrl-d` (also `Shift+Tab`). Tab completes and brackets close themselves; see [Completion and brackets](#completion-and-brackets).
- **Ex commands:**
  - Ranges: `%`, `.`, `$`, numbers and `'<,'>`.
  - `:w`, `:q`, `:wq`, `:x`. Quitting goes back to the project list.
  - `:e file` opens or creates a file.
  - `:s/pat/rep/gi`, `:d`, `:y`, `:>`, `:<`, `:j`, `:noh`, `:u`, `:red`.
  - `:make` compiles.
  - `:Format` (also `:fmt`) formats the file; with a range, such as `:'<,'>Format`, it only re-indents those lines.
  - `:set` supports `nu`, `rnu`, `wrap`, `et`, `hls`, `ap` (auto-closing brackets), `spell`, each with a `no…` form, and `sw=N`.
- **Clipboard:**
  - Yank and put use the system clipboard (`unnamedplus`, via `wl-copy`/`wl-paste`). You can turn this off in Settings.
  - `Ctrl+Shift+V` pastes.
  - `Ctrl+C` in visual mode copies.

## Completion and brackets

In insert mode, **Tab** completes what you are typing:

| You type | Tab offers |
|---|---|
| `\sec` | Commands: about 450 common ones plus those defined in your project (`\newcommand`, `\DeclareMathOperator`...). Commands that take an argument get `{}` with the cursor inside. |
| `\begin{ite` | Environments. The matching `\end{itemize}` is added with the cursor inside (and `\item` for lists) unless an `\end` is already waiting below. |
| `\end{` | The environment that is still open comes first. |
| `\ref{`, `\eqref{`, `\cref{`... | Every `\label` in the project. |
| `\cite{`, `\citep{`, `\parencite{`... | Keys from the project's `.bib` files, with their titles. After a comma it completes the next key. |
| `\input{`, `\include{`, `\includegraphics{`, `\bibliography{`... | Project files of the right type. |
| `\usepackage{`, `\documentclass{` | Common packages and classes, and `.sty`/`.cls` files in the project. |
| a word | Longer words from the open file. |

With one match it is inserted at once; with several a menu opens:
- **Tab** / **↓** / `Ctrl-n` go down, **Shift+Tab** / **↑** / `Ctrl-p` go up.
- **Enter** accepts. Clicking an item also accepts it.
- Typing narrows the list.
- `Ctrl-e` closes the menu. **Esc** closes it and leaves insert mode.

When there is nothing to complete (at the start of a line, after a space) Tab indents as usual. `Ctrl-n` always completes. A completion is one step for `u`, and `.` repeats it.

**Brackets close themselves:**
- **Pairs:** `(`, `[` and `{` insert `)`, `]` and `}` with the cursor between. After a backslash you get the LaTeX pairs: `\(` `\)`, `\[` `\]` and `\{` `\}`.
- **Typing the closer** steps over the one that is already there, so typing `\frac{a}{b}` gives exactly that.
- **Backspace** in an empty pair deletes both halves.
- **Enter** between a pair puts the closer on its own line, with an indented line for the cursor.
- **When no pair is added:** before a word, or when the line already has more closing brackets than opening ones.

Both can be switched off in Settings (or with `:set noap`).

## Spell checking

OmaTeX checks the prose in `.tex` files against the system's English Hunspell dictionary (`hunspell-en_us`). Misspelled words get a red wavy underline. The word you are typing is left alone until you move off it.

**Fixing a word:**
- **Right-click** it, or put the cursor on it and press `z=`. A menu lists suggestions.
- Click one, or pick it with `j`/`k` (or Tab, ↓, ↑) and **Enter**, or press its number. **Esc** closes the menu.
- `u` undoes the replacement.
- `]s` and `[s` jump to the next and previous misspelled word.

**Adding a word:** The last row of the menu, or `zg`, adds the word to your personal dictionary, `~/.local/share/omatex/dictionary.txt`. It is one word per line and you can edit it by hand; changes are picked up the next time OmaTeX starts.

**What is not checked:**
- Command names, comments and math (`$…$`, `\[…\]`, `equation`, `align` and the like).
- Verbatim and code: `\verb`, `verbatim`, `lstlisting`, `minted`, TikZ pictures.
- Arguments that are not prose: labels, references, citations, file names, packages, colours, lengths, URLs.
- Words with digits, all-capital acronyms such as `PDF`, and names with inner capitals such as `LaTeX`.

**Settings:** turn checking off, or pick another installed English dictionary (such as `en_US-large`, `en_GB`), under **Check spelling in**. `:set nospell` turns it off in the open project until you leave it.

## Formatter

The formatter tidies `.tex`, `.sty` and `.cls` files:

- Indents environments, `{ }` groups and `\[ \]` one level each. The body of `document` stays flat.
- Hangs text after `\item` under its item.
- Lines up the `&` columns of tables, `align`, matrices and `cases`. `&=` stays together.
- Removes trailing spaces and turns runs of blank lines into one.

It only changes whitespace that TeX ignores. Verbatim environments (`verbatim`, `lstlisting`, `minted`, `comment`, and any defined with `\DefineVerbatimEnvironment` or `\lstnewenvironment`), `\verb`, `\url` and comments are left as they are. Before anything is replaced, the result is checked to contain exactly the same text apart from whitespace; if it doesn't, nothing changes. Formatting is a single undo step (`u`).

The indent width is the editor's (Settings, or `:set sw=4`). `:set noet` indents with tabs.

## Home screen keys

`j`/`k` move, `Enter`/`o` open, `/` searches, `n` creates a new project, `i` imports a `.zip`. Right-click a project for every action (rename, tags, copy, save as template, downloads, open folder, archive, trash).

## Importing a zip

**Import .zip** (or `i`, or dropping `.zip` files on the home screen) makes a new project from each archive, named after the zip file, with a fresh history.

- If everything sits in one folder inside the zip, that folder is dropped.
- The main file is the `.tex` with `\documentclass`, preferring `main.tex`, then the shallowest.
- The engine follows a `% !TEX program = xelatex` line; `fontspec`, `unicode-math` or `polyglossia` mean XeLaTeX; otherwise your default engine is used.
- Paths that would land outside the project, symlinks, `.git` folders and `__MACOSX`/`.DS_Store` clutter are left out. Archives over 20,000 files or 2 GB unpacked are refused, and a failed import leaves nothing behind.

## Where things live

```
~/.local/share/omatex/projects/<id>/project.toml   name, tags, archived/trashed, engine, main file
~/.local/share/omatex/projects/<id>/files/         your sources: a normal git repository
~/.local/share/omatex/projects/<id>/build/         latexmk output (PDF, logs, SyncTeX)
~/.local/share/omatex/templates/<id>/              your templates
~/.local/share/omatex/dictionary.txt               your spelling dictionary
~/.config/omatex/config.toml                       settings
```

`OMATEX_HOME=/some/dir` keeps projects, settings and downloads inside that folder instead. This is useful for trying things out.

Because the `files/` folders are plain git repositories, you can also use `git log`, `lazygit` or a remote on them yourself. If git has no identity configured, commits use your login name (`$USER@localhost`) without changing your git config.

## Omarchy integration

- **Colours:** read from `~/.local/state/omarchy/current/theme/colors.toml` and refreshed whenever the theme changes. The PDF can optionally be tinted with the theme colours (Settings).
- **Font:** the Omarchy monospace font (`omarchy font set …`), with its text size taken from `omarchy display text size`.
- **Window shape:** square corners when Hyprland rounding is 0.
- **Window class:** `omatex`, for Hyprland window rules.

## Development

```bash
cargo test            # unit + integration tests (compiles real LaTeX when latexmk is installed)
cargo run -- --list
```
