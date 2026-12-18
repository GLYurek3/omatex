# OmaTeX

An latex editor made in MY image, tuned for Omarchy, and inspired by Overleaf.

![A project in OmaTeX: the rail and the file tree with the file outline on the left, the Vim editor in the middle, and the compiled PDF on the right with Recompile above it. Show in PDF has highlighted the equation under the cursor.](docs/screenshots/editor.png)

- **Projects home screen**: search, sort, tags, archive, trash, copies, and quick downloads (zip, PDF).
- **Import from zip**: bring in a project from Overleaf or anywhere else with **Import**, or drop `.zip` files onto the home screen.
- **Working with others, no server needed**: send your changes as one file by any route you like (email, chat, a USB stick). The others merge it, settling any clashes line by line. Or start a **live session**: others join with an invite code you approve, over an encrypted peer-to-peer connection, and you can **chat** while you work.
- **Templates**: seven built-in ones (blank, article, report/thesis, beamer, homework, letter, CV). You can save any project as your own template, and drag the templates into the order you like.
- **Reviewing, as in Overleaf**: track changes, comments with replies, and accept or reject, each person in their own colour. Editing, Reviewing and Viewing modes, switched from the top bar. Works in live sessions too.
- **Project view**: file tree with the file outline under it, a Vim editor and a live PDF preview with SyncTeX in both directions. Layouts as in Overleaf: split view, editor only, PDF only, or the PDF in a separate window.
- **Spell checking** in English: misspelled words get a red underline; right-click one (or `z=`) for suggestions. Commands, math, labels, citations and file names are not checked.
- **History in git**: every project is a git repository. Changes are committed automatically every minute (you can change this), plus snapshots before risky operations. You can browse diffs, restore a version or download any version.
- **Follows Omarchy live**: colours from the current theme (made with Lumon in mind), the Omarchy monospace font, text size and corner rounding. Switching themes restyles the open window immediately.

## Screenshots

<table>
<tr>
<td width="50%"><img src="docs/screenshots/home.png" alt="The project list with tags, a pinned project and quick actions"></td>
<td width="50%"><img src="docs/screenshots/history.png" alt="History: versions by day with a tag and a branch, one version selected with the files it changed and its diff"></td>
</tr>
<tr>
<td><b>Home screen.</b> Projects with tags, pinning, search and quick actions.</td>
<td><b>History.</b> Every version, the files it changed and its diff; commit, restore, download, tag or branch.</td>
</tr>
<tr>
<td><img src="docs/screenshots/references.png" alt="The reference manager showing a project's references and the BibTeX of one"></td>
<td><img src="docs/screenshots/live-editing.png" alt="Two windows in a live session, each showing the other person's cursor and selection with their name"></td>
</tr>
<tr>
<td><b>References.</b> A library shared by all projects; cite from it at the cursor.</td>
<td><b>Live session.</b> Two people editing one file, each seeing the other's cursor.</td>
</tr>
</table>

The screenshots use the Lumon theme and a made-up project.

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

The window is laid out as in Overleaf:

- **The top bar** is about the project as a whole: **⏴ Projects**, the project's name (click it to rename), the review mode, **🕓 History**, **◫ Layout**, the live session, **⇅ Share** and **⚙** Settings. In a narrow window its buttons shrink to icons, so the name keeps its room.
- **The rail** on the left edge opens the panels: **🗀** files and the file outline, **💬** review, **💭** chat and **📖** references. The review and chat buttons show a count: changes and comments to look at, and messages you have not read.
- **Compiling** sits above the PDF: **▶ Recompile**, its **⏷** menu, the **🖹** logs and **⬇** Download PDF. The icons say what they are when you hover them. When no PDF is on screen (Editor only, the PDF in its own window, or History in its place) they move to the top bar. When a bar gets narrow, its other buttons turn into icons first; Recompile keeps its label as long as it fits.

| | |
|---|---|
| Where you left off | Opening a project returns to the file you had open, with the cursor where it was, and every other file you had opened keeps its own position. This stops once the project was last open 90 days ago or more (about 3 months); change the limit, or turn it off, in Settings → **Projects**. |
| Recompile | Happens automatically 1.5 s after you stop typing. Also `Ctrl+Enter`, `Ctrl+S` (save and compile), `:make`, or **▶ Recompile** above the PDF. The **⏷** menu next to it has auto compile, a clean rebuild, stop, the engine and the main-document setting. **🖹** beside them shows the logs: the errors and warnings, and the raw log. A badge on it counts the errors (red), or the warnings when there are no errors. |
| Compiler | pdfLaTeX, XeLaTeX or LuaLaTeX per project (pick it in the ⏷ menu next to **Recompile**), through `latexmk` (bibtex/biber are handled for you). |
| Errors | The ✖/⚠ counter opens the log. Click an entry to jump to the line. Lines with problems are marked in the editor gutter; hover the marker for the message. |
| Layout | The **◫ Layout** menu, or `:layout split`, `:layout editor`, `:layout pdf`, `:layout window`. **Split view** puts the editor and PDF side by side. **Editor only** hides the PDF. **PDF only** hides the file tree and editor; double-click the PDF to jump to the code in split view. In **Editor only** and **PDF only** a **⇄ PDF only** / **⇄ Editor only** button in the top bar swaps between the two in one click. **PDF in a separate window** gives the PDF its own window (for a second monitor), with **Recompile** and **Dock**; closing that window docks the PDF again. The choice is remembered. |
| References | **📖** on the rail, `Ctrl+Shift+R` or `:Refs` opens the citation manager: cite from your library at the cursor, with the reference copied into the project's `.bib`. See [References and citations](#references-and-citations). |
| Spelling | Misspelled words in `.tex` files get a red underline. Right-click one for suggestions. See [Spell checking](#spell-checking). |
| Breaking lines while typing | Turn on **Break lines while typing** in Settings → **Editor** and set the **Line width** (80 characters by default; a faint guide marks it). When typing in insert mode goes past it, the line breaks at the last space that fits, and the word you are typing comes down with the cursor, along with anything after it on the line. The new line keeps the indentation, and a `%` comment goes on as a comment (`\%` is not a comment). A word longer than the line goes on a line of its own. `u` undoes the breaks together with the typing. `:set tw=N` changes the width until you leave the project, and `:set tw=0` turns it off. |
| Word count | Turn on **Show word count, headers and math** in Settings → **Editor**. The status line then shows, after the file name, the document's words, headers (`\section`, `\chapter`...), inline math (`$...$`, `\(...\)`) and display math (`\[...\]`, `equation`, `align`...), like Overleaf's word count. It counts the whole document: the main file and the files it pulls in with `\input`, `\include`, `\subfile` or `\import`, as they are in the editor, saved or not. Only the body counts, not the preamble; commands, comments, math, code, labels, citations and file names are not words. Hover over the counters for words in text, headers and captions separately. |
| PDF → code | Double-click in the PDF. |
| Code → PDF | Double-click in the editor (it also selects the word), or click the small **→** on the line between the editor and the PDF (as in Overleaf). Double-clicking needs the PDF on screen: beside the editor or in its own window. |
| PDF zoom and pan | `Ctrl+scroll`, or **Fit** / **-** / **+**. Hold the middle mouse button and drag to move the page around. |
| PDF keys | Click the PDF to give it the keyboard (a thin line shows it has it); `Esc` or a click in the editor gives it back. In **PDF only** and in its own window it always has the keyboard. With Vim keys: `j`/`k` scroll, `h`/`l` move sideways, `Ctrl-d`/`Ctrl-u` half a screen, `Ctrl-f`/`Ctrl-b` and `Space`/`Shift+Space` a screen, `J`/`K` next and previous page, `gg`/`G` first and last page, `12G` (or `12gg`) page 12, `+`/`-` zoom, `=` fit width. Counts work (`3j`). Without Vim keys: arrows, `Page Up`/`Page Down`, `Space`/`Shift+Space`, `Home`/`End` for the first and last page, and `+`/`-`/`=` for zoom. |
| Format | `Ctrl+Shift+F`, `:Format`, or **Format document** in the ⏷ menu next to **Recompile**. Settings can also format on every save. See [Formatter](#formatter). |
| File outline | Under the file tree, as in Overleaf: the sections of the open `.tex` file (`\part`, `\chapter`, `\section` down to `\subparagraph`), nested, with a line down from each section beside what is in it. Click one to go to it, or its **▾** to fold what is under it; the section the cursor is in is highlighted. Click **File outline** to fold it away, and drag the line above it to give it more or less room. Sections in files you `\input` or `\include` are not shown, as in Overleaf. |
| Mode | The **✏ Editing ⏷** menu in the top bar switches between Editing, Reviewing (track changes) and Viewing, as in Overleaf. See [Reviewing](#reviewing). |
| Review | **💬** on the rail, `Ctrl+J` (without Vim keys) or `:review` opens the review panel beside the editor: tracked changes and comments, each next to its text. See [Reviewing](#reviewing). |
| Chat | **💭** on the rail or `:chat` opens the chat on the right, for talking with the others in a live session. See [Chat](#chat). |
| Files | The icons above the file tree: new file, new folder and upload (hover one to see where it puts things), or drag files onto the window. The file tree can be made quite narrow; long names are shortened to fit. Right-click a file to rename, move, delete or set the main document. Renaming to a path such as `figures/plot.png` moves the file. |
| History | **🕓 History** in the top bar (or a click on the last version's stamp in the status line) shows the versions in the PDF's place, by day, with their branches and tags. **✔ Commit now…** records your work as a version with a name you choose. **All** lists every version; **Named** leaves out the ones OmaTeX recorded on its own (auto-commits and snapshots). Select a version to see who made it, when, and whether it is signed, then the files it changed with how many lines each gained and lost; pick a file to read just its changes, or **All files**. **↺ Restore** brings the version back and **⬇ Download** saves it as a zip; **⋯** tags it or starts a branch there. A restore never loses anything: the current state is committed first. |
| Branches and tags | The **🔀 branch ⏷** menu at the top of History switches branches and makes new ones; **Branches & tags…** in it merges, renames and deletes them and manages tags. See [Branches, tags and signing](#branches-tags-and-signing). |
| Download | The PDF: **⬇** next to the logs icon. The source as a zip: **📦** on the project's row on the home screen, or right-click the project there. Any older version: **⬇ Download** in History. Files go to `~/Downloads`. |

Everything is saved automatically (700 ms after the last edit) and committed when you leave a project or close the window.

## Vim

Vim key bindings are on by default, in the editor, the project list and the PDF viewer. To turn them off (or on again), use **Vim key bindings** in Settings → **Editor**. Before they go on, OmaTeX asks you one question, "How do you quit Vim?" (`Esc`, then `:q` and `Enter`), so nobody ends up stuck in normal mode. A wrong answer explains the right one and leaves them off. Without them, everything uses the usual keys; see [Without Vim](#without-vim).

The editor uses its own Vim engine. It supports:

- **Modes:** normal, insert, replace, visual, visual-line, visual-block (`Ctrl-v`, see [Block selection](#block-selection-ctrl-v)) and command-line, with counts, registers (`"a`–`"z`, `"0`, `"+`, `"_`) and the `.` repeat.
- **Motions:** `h j k l`, `w W b B e E ge`, `0 ^ $`, `gg G`, `f F t T ; ,`, `%`, `{ }`, `H M L`, `gj gk`, `/ ? n N * #`, and marks (`m`, `'`, `` ` ``).
- **Operators:** `d c y > < = g~ gu gU gc`, combined with any motion or text object. `=` re-indents (`==`, `gg=G`, or `=` in visual mode).
- **Comments:** `gcc` comments or uncomments the line (`3gcc` for three lines), and `gc` does the same for a selection in any visual mode or with a motion (`gcip`, `gcae`). Like vim-commentary, if every non-blank line is already a comment the lines are uncommented; otherwise they are all commented, with `% ` at the smallest indent. Blank lines are left alone. Other files use their own marker (`#` in Python or shell scripts, `//` in C or Rust, `--` in Lua).
- **Text objects:** `iw aw iW aW`, quotes, brackets (`ib ab iB aB i[ a[`…), and two for LaTeX: `i$ a$` (inline math) and `ie ae` (the enclosing `\begin…\end` environment).
  - Bracket objects also reach forward on the current line, so `ci{` on `\section{Old}` changes the title.
- **Editing commands:** `x X s S D C Y r R ~ J gJ p P u Ctrl-r . i I a A o O v V Ctrl-v gv`.
- **Scrolling:** `Ctrl-d/u/f/b/e/y`, `zz zt zb`.
- **Spelling:** `]s` and `[s` (next and previous misspelled word), `z=` (suggestions), `zg` (add the word to your dictionary).
- **Quitting:** `ZZ ZQ`.
- **Insert mode:** autoindent, plus `Ctrl-w`, `Ctrl-u`, `Ctrl-t` and `Ctrl-d` (also `Shift+Tab`). Tab completes and brackets close themselves; see [Completion and brackets](#completion-and-brackets). Tab also expands macros such as `fra` → `\frac{}{}`; see [Tab macros](#tab-macros).
- **Ex commands:**
  - Ranges: `%`, `.`, `$`, numbers and `'<,'>`.
  - `:w`, `:q`, `:wq`, `:x`. Quitting goes back to the project list.
  - `:e file` opens or creates a file.
  - `:s/pat/rep/gi`, `:d`, `:y`, `:>`, `:<`, `:j`, `:noh`, `:u`, `:red`.
  - `:make` compiles.
  - `:Refs` (also `:refs`, `:Cite`, `:Bib`) opens the citation manager.
  - `:chat` opens or closes the chat.
  - `:review` opens or closes the review panel; `:review comment` comments on the selection, `:review track` turns track changes on and off, and `:review editing`, `:review reviewing`, `:review viewing` pick the mode.
  - `:Format` (also `:fmt`) formats the file; with a range, such as `:'<,'>Format`, it only re-indents those lines.
  - `:set` supports `nu`, `rnu`, `wrap`, `et`, `hls`, `ap` (auto-closing brackets), `ac` (suggestions while typing), `spell`, each with a `no…` form, `sw=N` and `tw=N` (break lines past column N while typing; 0 is off). With `nowrap` (or **Wrap long lines** off in Settings), long lines run off to the right and scroll sideways: the view follows the cursor, and Shift+wheel, a touchpad or the scrollbar along the bottom scroll it.
- **Clipboard:**
  - Yank and put use the system clipboard (`unnamedplus`, via `wl-copy`/`wl-paste`). You can turn this off in Settings.
  - `Ctrl+V` pastes in insert mode and on the command line; in normal mode it starts a block selection. `Ctrl+Shift+V` pastes anywhere.
  - `Ctrl+C` in visual mode copies.

## Without Vim

With **Vim key bindings** off, the editor has no modes: it is always ready for typing, like most editors. The status line shows no mode.

| Keys | What they do |
|---|---|
| Arrows, `Home`, `End`, `Page Up`, `Page Down` | Move. `Home` goes to the first non-blank character, then to the start of the line. Left and Right go on to the next or previous line. |
| `Shift` + any of those | Select. Typing, `Backspace`, `Delete` or a paste replace the selection. |
| `Ctrl+Left` / `Ctrl+Right` | Move by words (`Shift` too to select). `Ctrl+Home` / `Ctrl+End` go to the start and end of the file. |
| `Ctrl+Backspace` / `Ctrl+Delete` | Delete the word before or after the cursor. |
| `Ctrl+A` | Select everything. |
| `Ctrl+C`, `Ctrl+X`, `Ctrl+V` | Copy, cut, paste. With nothing selected, copy and cut take the whole line. |
| `Ctrl+Z`, `Ctrl+Y` (or `Ctrl+Shift+Z`) | Undo and redo, a word at a time. |
| `Ctrl+F`, `F3`, `Shift+F3` | Find, next match, previous match. `Enter` jumps to the match; `Esc` closes the find box. |
| `Tab` / `Shift+Tab` | On a selection of several lines: indent or outdent them. Otherwise completion, [tab macros](#tab-macros) and indentation work as in insert mode. |
| Mouse | Click to place the cursor, drag or `Shift+click` to select, double-click to select a word (and show it in the PDF). |

Completion, closing brackets, tab macros, breaking lines while typing and spell checking all work the same. `Ctrl+S` saves and compiles.

## Block selection (Ctrl-v)

`Ctrl-v` (or `Ctrl-q`) selects a rectangle: the same columns on every line, as in Vim. The status line shows `V-BLOCK`. Move with any motion; `$` stretches the block to the end of each line, and the block keeps its width across short lines. `o` jumps to the opposite corner and `O` to the other end of the same line. `v`, `V` and `Ctrl-v` switch between the visual modes, and `gv` brings the last block back.

| Key | Does |
|---|---|
| `I` | Insert before the block. What you type on the first line is added to every line when you press `Esc`. Lines too short to reach the block are skipped. |
| `A` | Append after the block on every line, padding short lines with spaces. After `$`, appends at each line's end. |
| `c` / `s` | Replace the block with what you type, on every line that reaches it. |
| `C` | Change from the block's left edge to the end of each line. |
| `d` / `x` | Delete the block. `D` deletes from its left edge to each line's end; `X` deletes the whole lines. |
| `y` | Yank the block. `p` / `P` put it back as a block, padding short lines and adding lines at the end if needed. This also works through the system clipboard. |
| `r` | Replace every character in the block with the next one you type. |
| `~` `u` `U` | Toggle, lower or upper case. |
| `>` `<` | Shift the text from the block's left edge to the right or left. |
| `p` | On a block: replace it with the register. A piece of a line goes on every line of the block. |

Each block change is a single undo step.

## Branches, tags and signing

The **🔀** menu with the current branch's name at the top of History switches branches; its **Branches & tags…** opens the full list.

- **Branches** are separate lines of versions, for example a shorter draft next to the full paper.
  - **New branch** starts one from the current version. **Branch from here** in History starts one from an older version.
  - **Switch** opens another branch. Your work is saved and committed first, so nothing is lost, and the open files reload.
  - **Merge** brings another branch's changes into the current one. If both branches changed the same lines, the merge is undone and nothing changes; OmaTeX names the files so you can copy the changes over by hand.
  - **Rename** and **Delete**. If a branch has versions that no other branch has, you are asked again before they are lost.
- **Tags** name a version, such as `submitted` or `v1.0`, with an optional message. Make one with **New tag** or **Tag this version** in History. **Show** selects the tagged version in History.
- **Signing**: turn on **Sign commits and tags with GPG** in Settings → **History & signing**, then pick a key, or leave the key on git's `user.signingkey`. Every commit is then signed, including automatic ones, as are tags. History shows each version's signature. GPG may ask for your passphrase (through pinentry) when its cache runs out. If signing fails, the commit is not made and you see why.

## Reviewing

Reviewing works like Overleaf's: changes are tracked, comments sit beside the text they are about, and everything is accepted or rejected one at a time or all at once. Open the review panel with **💬** on the rail, `Ctrl+J` without Vim keys, or `:review`. Every change and comment is shown on a card lined up with its line in the editor; click a card to go to its text. The panel opens by itself when a project has changes or comments to look at.

**Modes.** The mode menu in the top bar (**✏ Editing ⏷**, **📝 Reviewing ⏷** or **👁 Viewing ⏷**, coloured when it is not Editing) switches between the three modes Overleaf has. The top of the review panel says which one is on.

| Mode | What it does |
|---|---|
| **Editing** | Edits are not tracked (the usual way). |
| **Reviewing** | Track changes is on: what you type is shown as an insertion, in your colour and underlined, and what you delete stays visible as a marker (point at it to see the text). `Ctrl+Shift+A` or `:review track` turns it on and off. |
| **Viewing** | The files are read-only: edits are undone at once. Comments still work. |

**Accepting and rejecting.** Each change card has **✔** (accept: the text stays as it is now) and **✖** (reject: the insertion is taken out, or the deleted text comes back). Select some text to accept or reject all the changes in it at once. **Overview** lists every file's changes and comments, with **Accept all** and **Reject all** (after asking). Typing inside your own insertion just makes it longer, and putting back text you deleted takes the deletion away; undo does the same.

**Comments.** Select some text, then **💬 Add comment** in the panel, `Ctrl+Shift+C` or `:review comment`. Type the comment and press `Enter` (`Shift+Enter` for a new line, `Esc` to cancel). Commented text is shaded. Anyone can reply under a comment; the **⋯** menu on your own messages edits or deletes them. **✔** resolves a comment, and the **✔ N** tab lists the resolved ones, where they can be re-opened or deleted.

Changes and comments follow the text as it is edited, also by others and by programs outside OmaTeX. They are kept in the project (in `review.json`, next to `project.toml`, not in git), so they are still there next time. Names are your name from Settings → **Working with others** (or your git name).

## Working with others

OmaTeX needs no server to share a project: changes travel as a **change file** (`.omatex`) that you send any way you like.

1. **Start**: open the project, then **⇅ Share → Send changes as a file…**. The file is saved in Downloads as `Project (from Your Name).omatex`. Send it to your collaborators. They open it with **Import** on the home screen (or drop it there), which makes the project for them with its full history.
2. **Send your changes**: the same **Send changes as a file…**. Your current work is saved as a version first. The file always holds the whole history, so it can be merged whatever the other person already has.
3. **Get changes**: **⇅ Share → Get changes from a file…**, or drop the file onto the project window, or **Import** it on the home screen, which opens the matching project. Your work is saved as a version first. Then a merge screen shows who sent it, their versions and the files they changed:
   - if only they changed things since you last shared, their versions are taken as they are (**Take their changes**);
   - if you both changed different places, everything merges on its own;
   - if you both changed the same lines (or lines next to each other), each place is shown side by side. Pick **Keep mine**, **Keep theirs** or **Keep both** (mine first), or **All mine** / **All theirs** for a whole file. Files that are not text, or that one of you deleted, are kept whole: you pick whose.

   **Merge** is ready once every place has a choice. Nothing changes until you press it, and **Cancel** leaves the project as it was. The merge is recorded as a version (`Merge changes from …`), and History shows both sides.

Change files are checked before anything is merged: git verifies every object, and links or submodules are refused, so a file cannot point outside the project. A change file for a different project is refused with a message.

### Live sessions

A live session connects OmaTeX windows over the internet, still without a server of your own.

![The host's session window: the invite code, Sam Rivera asking to join with Allow and Deny, and on the right Sam's window waiting to be let in](docs/screenshots/live-join.png)

1. **Host**: open the project, then **⇅ Share → Start live session…**. A window shows an **invite code**; **Copy code** and send it to the people you want (up to about five).
2. **Join**: **⇅ Join live session** on the home screen (or **⇅ Share → Join a live session…**), then paste the code. The host sees who is asking, with the first letters of their key, and presses **Allow** or **Deny**. A wrong or old code is refused without bothering the host.
3. **In the session**: the person who joins gets the project with its full history. If they already have it, their own work is first saved as a version (`Snapshot before joining … live session`, in History), then their copy takes the session's text. The **●** button in the top bar shows the session window: who is in it, **Remove** (host) and **End session** / **Leave session**.

Everyone edits the same files at once. What you type reaches the others as you type it, and changes never clash: two people typing in the same line both keep their words. Each person's cursor and selection are shown in their colour, with their name above it. Files added, changed or deleted in the project folder (by OmaTeX or another program) are shared too, within about a second.

**Reviewing** works in a session too: tracked changes and comments go to everyone along with the text, each in its author's colour. Each person picks their own mode, so one can review while another edits. Accepting, rejecting, replying and resolving reach the others at once. When you join, the session's changes and comments replace your own for the files it shares.

**Chat** works in a session: see [Chat](#chat).

**Undo** takes back only your own typing, never someone else's. When the session ends, undo history from the session is cleared, so it cannot bring back text over others' changes.

The session ends when the host ends it, closes the project or quits; everyone keeps their copy with all the edits. Versions are still yours: commit when you like, and **⇅ Share → Send changes as a file…** works as before.

Connections are end-to-end encrypted ([iroh](https://www.iroh.computer/), QUIC) and go straight between computers when they can. When they cannot, a **relay** passes the encrypted traffic along. Settings → **Working with others** chooses it: iroh's free public relays (the default), a relay you run, or none (then only computers on the same network or VPN can join). The same page sets **Your name**, which others see; empty uses your git name.

**The invite code names the host's relay**, and whoever joins with it uses that relay for the session, whatever their own setting is. So if you run your own [iroh relay](https://docs.rs/iroh-relay), the people you invite find you through it without setting anything up; the join window says which relay the session uses. Their settings stay as they are. Codes from older versions of OmaTeX name no relay; joining with one uses your own setting, as before.

### Chat

**💭** on the rail (or `:chat`) opens a chat on the right side of the window, as in Overleaf. What you write reaches everyone in the live session; type a message and press `Enter` (`Shift+Enter` for a new line). Your own messages are on the right, the others' on the left with their name in their colour, and messages one person sends close together are grouped. Point at a time to see the date.

While the chat is closed, a new message pops up at the bottom of the window and the **💭** button counts the ones you have not seen.

The chat stays with the project (in `chat.json`, next to `project.toml`, not in git), so you can read it again later. Someone who joins a session sees what was said before, and when a session starts, everyone's earlier messages for the project are put together. Without a live session the chat can be read but not written to.

## References and citations

OmaTeX keeps a **reference library** shared by all your projects, and cites from it the way Overleaf's reference manager does. Open it with **References** on the project list, or in a project with **📖** on the rail, `Ctrl+Shift+R` or `:Refs`.

| | |
|---|---|
| Adding | Paste a DOI, an arXiv ID, an ISBN or a link to a paper (`doi.org`, `arxiv.org`) into the **Add** box and press Enter: the reference is looked up online and filled in. Paste BibTeX to add it as it is. **Import…** reads `.bib` and `.ris` files (from Zotero, Mendeley, JabRef, Google Scholar...). **✚ New** starts from a template for the type you pick. A reference the library already has (same DOI, or same title and year) is not added twice. |
| Keys | New references get keys like `knuth1984literate` (first author, year, first title word), with `a`, `b`... added when one is taken. Pasted BibTeX keeps its own key. Edit a reference and empty its key to make a new one. |
| Finding | Search by author, title, year, journal, key or DOI; every word must match. Sort by author, newest, recently added or title. |
| Citing | Pick a reference and press **Cite** or Enter (double-click works too). `\cite{key}` goes in at the editor's cursor, and the reference is copied into the project's `.bib` if it is not there yet. In an existing `\cite{...}` the key is added to it. `Ctrl+click` and `Shift+click` pick several to cite at once. Settings → **References** chooses the command (`\cite`, `\citep`, `\citet`, `\parencite`, `\textcite`, `\autocite`, `\footcite`). |
| This project | The **This project** tab lists the project's own `.bib` entries; **Show in editor** opens one at its line. The window warns about cited keys that have no reference (and adds those your library has), about `.bib` syntax errors, and when the main file does not load a bibliography yet, with a button that adds `\bibliography{...}` (or `\addbibresource` and `\printbibliography` with biblatex). |
| Editing | **Edit** changes a library reference as BibTeX; the 🗑 button deletes it after asking. Projects keep their own copies, so neither changes a project's `.bib`. |

Online lookups send only the identifier, to doi.org (Crossref and DataCite), arXiv or Open Library, using `curl`. Turn them off in Settings → **References**; pasting BibTeX and importing files work offline. The library is a plain BibTeX file (see [Where things live](#where-things-live)): you can also edit it in another program, and OmaTeX reloads it when it changes.

## Completion and brackets

In insert mode, suggestions pop up by themselves as you type, and **Tab** and **Shift+Tab** move through them:

![Typing \cite{s suggests a reference from the library that the project does not have yet](docs/screenshots/cite-completion.png)

| You type | The menu offers |
|---|---|
| `\sec` | Commands: about 450 common ones plus those defined in your project (`\newcommand`, `\DeclareMathOperator`...). Commands that take an argument get `{}` with the cursor inside. |
| `\begin{` | About 230 environments, each labelled with its kind (list, float, table, math, matrix, theorem, beamer, drawing, code...), plus those defined in your project (`\newenvironment`, `\newtheorem`, `\newtcolorbox`, `\newlist`...). The matching `\end{...}` is added with the cursor inside, unless an `\end` is already waiting below. Lists start with `\item` (`\question`, `\task`, `\choice`... in exam and tasks lists); environments that need an argument, such as `tabular` or `minted`, put the cursor in it. |
| `\end{` | The environment that is still open comes first. |
| `\ref{`, `\eqref{`, `\cref{`... | Every `\label` in the project. |
| `\cite{`, `\citep{`, `\parencite{`... | Keys from the project's `.bib` files, with their titles, then those from your reference library. Type an author, a title word or a year to search them (`\cite{knuth 1984`). Picking a library reference copies it into the project's `.bib`. After a comma it completes the next key. |
| `\input{`, `\include{`, `\includegraphics{`, `\bibliography{`... | Project files of the right type. |
| `\usepackage{`, `\documentclass{` | Common packages and classes, and `.sty`/`.cls` files in the project. |
| a word | Longer words from the open file. |

The menu opens after `\` and a letter, at once inside `\begin{`, `\ref{`, `\cite{` and the other arguments above, and after three letters of a word. Nothing is picked at first, so typing, **Enter** and the arrow keys work as usual until you press Tab.

- **Tab** picks the first item and then moves down; **Shift+Tab** moves up. Both wrap around. `Ctrl-n` and `Ctrl-p` do the same.
- **Enter** accepts the picked item. Clicking an item also accepts it.
- When there is only one match, **Tab** accepts it straight away.
- Once an item is picked, **↓** / **↑** and Page Down / Page Up move through the menu too.
- Typing narrows the list; a space or other punctuation closes it.
- `Ctrl-e` closes the menu, and it stays closed for that word. **Esc** closes it and leaves insert mode.

When there is nothing to complete (at the start of a line, after a space) Tab indents as usual. A completion is one step for `u`, and `.` repeats it.

If you prefer the menu only on demand, turn off **Show suggestions while typing** in Settings → **Spelling & completion** (or `:set noac`); Tab then opens it.

**Brackets close themselves:**
- **Pairs:** `(`, `[` and `{` insert `)`, `]` and `}` with the cursor between. After a backslash you get the LaTeX pairs: `\(` `\)`, `\[` `\]` and `\{` `\}`.
- **Typing the closer** steps over the one that is already there, so typing `\frac{a}{b}` gives exactly that.
- **Backspace** in an empty pair deletes both halves.
- **Enter** between a pair puts the closer on its own line, with an indented line for the cursor.
- **When no pair is added:** before a word, or when the line already has more closing brackets than opening ones.

Both can be switched off in Settings (or with `:set noap`).

## Tab macros

In insert mode, type a macro's trigger and press **Tab**: `fra` becomes `\frac{}{}` with the cursor in the numerator. **Tab** then moves to the next place (the denominator) and, after the last one, out past the closing brace. **Shift+Tab** goes back. Some places come filled in, shown selected: `lim` gives `\lim_{n \to \infty}` with `n` selected. Typing replaces the selected text, and Tab keeps it. Macros work inside macros (`fra`, Tab, `sq`, Tab gives `\frac{\sqrt{}}{}`). The whole expansion is one step for `u`, and `.` repeats it.

A trigger that starts with a letter expands only at the start of a word, and one that ends with a letter only at the end of one, so `\sum`, `summary` and `sum|mer` leave `sum` alone. When the completion menu has opened by itself, Tab still expands the macro, and its footer says so. Inside a macro, Tab moves to the next place rather than picking from the menu; `Ctrl-n` picks. Leaving the macro (Esc, the arrow keys, a click elsewhere) ends it, and Tab works as usual again.

OmaTeX starts with these macros. Change, delete or add your own in Settings → **Tab macros**:

| Trigger | Becomes | | Trigger | Becomes |
|---|---|---|---|---|
| `fra` | `\frac{·}{·}` | | `dm` | `\[ · \]` on three lines |
| `sq` | `\sqrt{·}` | | `ali` | an `align*` environment |
| `sum` | `\sum_{i=1}^{n}` | | `bf` | `\textbf{·}` |
| `int` | `\int_{·}^{·}` | | `ita` | `\textit{·}` |
| `lim` | `\lim_{n \to \infty}` | | `sec` | `\section{·}` |
| `mk` | `$·$` | | `fig` | a `figure` with `\includegraphics`, caption and label |

**Writing an expansion:**
- `$1`, `$2` ... `$9` are the places, visited in that order.
- `$0` is where the cursor ends up. Without it, the cursor ends at the end.
- `${1:text}` is a place holding `text`.
- A `$` that is not followed by a digit stays a `$`, so `$$1$` is inline math with the cursor inside.
- A new line in the expansion keeps the indentation of the line you typed the trigger on, and a tab is one indent step.
- Triggers cannot contain spaces or a backslash.

**Add the missing defaults** brings back any default macros you deleted. Turn macros off with **Tab expands macros**. The macros are saved in `config.toml`.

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

**Settings:** turn checking off, or pick another installed English dictionary (such as `en_US-large`, `en_GB`), in Settings → **Spelling & completion** (**Check spelling** and **Language**). `:set nospell` turns it off in the open project until you leave it.

## Formatter

The formatter tidies `.tex`, `.sty` and `.cls` files:

- Indents environments, `{ }` groups and `\[ \]` one level each. The body of `document` stays flat.
- Hangs text after `\item` under its item.
- Lines up the `&` columns of tables, `align`, matrices and `cases`. `&=` stays together.
- Removes trailing spaces and turns runs of blank lines into one.

It only changes whitespace that TeX ignores. Verbatim environments (`verbatim`, `lstlisting`, `minted`, `comment`, and any defined with `\DefineVerbatimEnvironment` or `\lstnewenvironment`), `\verb`, `\url` and comments are left as they are. Before anything is replaced, the result is checked to contain exactly the same text apart from whitespace; if it doesn't, nothing changes. Formatting is a single undo step (`u`).

The indent width is the editor's (Settings, or `:set sw=4`). `:set noet` indents with tabs.

## Home screen keys

Press `?` (or `F1`) on the project list to see these keys.

With Vim keys:

| Keys | What they do |
|---|---|
| `j` / `k` (or the arrows) | Move down and up; counts work (`3j`). |
| `gg`, `G`, `5G` | First, last, fifth project. |
| `Ctrl-d` / `Ctrl-u`, `Ctrl-f` / `Ctrl-b` | Half a page, a page. |
| `Enter`, `o`, `l` | Open. |
| `/` | Search. `Esc` leaves the search box and clears it. |
| `n`, `i` | New project, import a `.zip`. |
| `p` | Pin or unpin. |
| `r`, `t`, `yy` | Rename, edit tags, make a copy. |
| `a` | Archive or unarchive. |
| `dd` (or `Delete`) | Move to the trash. |
| `u`, `D` | In the trash: restore, delete forever (after asking). |
| `gt` / `gT` | Next and previous page: All Projects, Archived, Trash, Templates, References. |

Without Vim keys: arrows, `Home`/`End`, `Page Up`/`Page Down`, `Enter` to open, `Ctrl+F` to search, `Ctrl+N` for a new project, `Ctrl+O` to import, `F2` to rename, and `Delete` to move to the trash (in the trash, to delete forever).

Right-click a project for every action (pin, rename, tags, copy, save as template, downloads, open folder, archive, trash).

## Pinning projects

Pinned projects stay at the top of the list, above a line, in whichever order you sort by. Pin one with the 📌 beside its name (it shows when you point at the row), **Pin to top** in its right-click menu, or `p`. Click the pin again to unpin. Pinning doesn't change a project's "last modified" date.

## Ordering templates

On the **Templates** page, drag a card to where you want it; a line shows where it will go. Right-click a card for **Move earlier**, **Move later**, **Move to the start** and **Move to the end**. **New Project** lists the templates in the same order. **Reset order** (at the top of the page, once you have changed it) goes back to the usual order. Templates you add later go after the ones you placed.

## Quick actions and tag colors

Each project row ends with icon buttons. Point at one to see what it does:

| Icon | Does |
|---|---|
| 🗐 | Make a copy |
| 📦 | Download the source as a `.zip` to `~/Downloads` |
| 📄 | Download the PDF to `~/Downloads` |
| 📥 / 📤 | Archive (hide from All Projects) / unarchive |
| 🗑 | Move to the trash |

In the trash, ↺ restores a project and ✖ deletes it forever, after asking.

Right-click a tag, in the sidebar or on a project, to pick its color. The eight theme colors follow your Omarchy theme. **Custom** picks any color, and **Automatic color** goes back to the color chosen from the tag's name. Colors are saved in `config.toml`.

## Importing a zip

**Import** (or `i`, or dropping `.zip` files on the home screen) makes a new project from each archive, named after the zip file, with a fresh history.

- If everything sits in one folder inside the zip, that folder is dropped.
- The main file is the `.tex` with `\documentclass`, preferring `main.tex`, then the shallowest.
- The engine follows a `% !TEX program = xelatex` line; `fontspec`, `unicode-math` or `polyglossia` mean XeLaTeX; otherwise your default engine is used.
- Paths that would land outside the project, symlinks, `.git` folders and `__MACOSX`/`.DS_Store` clutter are left out. Archives over 20,000 files or 2 GB unpacked are refused, and a failed import leaves nothing behind.

## Where things live

```
~/.local/share/omatex/projects/<id>/project.toml   name, tags, archived/trashed, engine, main file
~/.local/share/omatex/projects/<id>/positions.toml the open file and cursor positions from last time
~/.local/share/omatex/projects/<id>/review.json    tracked changes and comments (see Reviewing)
~/.local/share/omatex/projects/<id>/chat.json      the chat from live sessions (see Chat)
~/.local/share/omatex/projects/<id>/files/         your sources: a normal git repository
~/.local/share/omatex/projects/<id>/build/         latexmk output (PDF, logs, SyncTeX)
~/.local/share/omatex/templates/<id>/              your templates
~/.local/share/omatex/templates/order.txt          the order you dragged the templates into
~/.local/share/omatex/dictionary.txt               your spelling dictionary
~/.local/share/omatex/library.bib                  your reference library (BibTeX)
~/.config/omatex/config.toml                       settings, including your Tab macros
```

`OMATEX_HOME=/some/dir` keeps projects, settings and downloads inside that folder instead. This is useful for trying things out.

Because the `files/` folders are plain git repositories, you can also use `git log`, `lazygit` or a remote on them yourself. If git has no identity configured, commits use your login name (`$USER@localhost`) without changing your git config.

## Settings

**⚙ Settings** (on the project list, or the gear in a project) has seven pages: **Editor**, **Spelling & completion**, **Tab macros**, **Compiling & PDF**, **References**, **Projects** and **History & signing**. Each setting shows what it does under its name; switches turn things on and off, and settings that depend on another are dimmed while it is off. Changes apply and are saved at once. `Esc` closes the window.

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
