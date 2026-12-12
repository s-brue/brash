# Changelog

`brash-update` prints the entries of the versions after yours before it offers to update.
The headings are the version numbers (`## 0.1.5`); keep them that way.

## 0.1.42
- With the list of completions open, `Enter` takes the one chosen and does **not** run the line (a second `Enter` does).
- On an empty line, `Tab` takes the suggestion (like `→`), without running it. With something written, `Tab` completes as always.
- `brash` typed inside brash does nothing, instead of starting a brash in a brash.

## 0.1.41
- Every file of a release now has a signed **build provenance attestation**: `gh attestation verify <file> --repo qtx-es/brash` shows that
  it was built by this repository's release workflow from the tagged commit (see "Verifying a download" in the README).
- The release archives and the `.deb` and Arch packages carry `THIRD_PARTY_LICENSES`, the licenses and notices of the crates brash links.
- The copyright holder is now "qtx" (it was a personal name); the licenses are the same.
- Updated ratatui to 0.30 and crossterm to 0.29, and portable-pty to 0.9.

## 0.1.40
- brash is now licensed under **either the MIT license or the Apache License 2.0, at your option** (it was MIT only). Apache-2.0 adds an express
  patent grant; the two together are the usual choice of the Rust ecosystem. `LICENSE` is now `LICENSE-MIT` and `LICENSE-APACHE`; the
  release archives and the `.deb` and Arch packages carry both. Versions already published stay available under the MIT license.

## 0.1.39
- brash moves to **github.com/qtx-es/brash** (the old address, `s-brue/brash`, redirects). `brash-update` and the installer look there; with
  an older brash that has only `wget` (no `curl`) `brash-update` cannot follow the redirect: update with
  `curl -fsSL https://brash.qtx.es/install.sh | sh`, the short address of the installer (and `/uninstall.sh` for the uninstaller).
- The website is at [brash.qtx.es](https://brash.qtx.es).

## 0.1.38
- `ssh` (and any program that gets the whole terminal) no longer receives `^[[I` / `^[[O` when the window gains or loses the focus.

## 0.1.37
- The theme chosen with `Enter` in `brash-themes` is used at once, without opening another brash.

## 0.1.36
- **Idle screen** (`idle_fx`, after `idle_after` seconds without touching anything): `matrix`, `binary` or `hex` fill the empty part of the screen (`fixed_bar = 1`); what is written stays; it comes in and goes out
  with a fade; a key ends it. Several, apart by commas, take turns; `idle_color` (theme or green or a color), `idle_density`
  (low, medium, high) and `idle_lock` (it asks for your password on a key or the mouse; five seconds without input and the effect returns) go with it. **Glitch** (`error_glitch = 1`): the command that failed glitches where it was
  on the bar, with its own length, for half a second. **Sweep** (`cd_sweep = 1`): a light runs along the bar when the directory changes.
- `gradient` is `"theme"` by default: the lines of the bar go from the accent of the theme to its path color (`gradient = "off"`
  for plain lines, or two colors of your own as before).
- `brash-config` has a group *Effects* with `idle_fx`, `idle_after`, `idle_color`, `idle_density`, `idle_lock`, `error_glitch` and `cd_sweep` (all off by default), each with
  an example that moves, and the gradient has the option "from the theme".
- A shell of another user (`su`, `sudo su`, `sudo -i`, `login`) opens under a line that says who and how to leave, and closes
  with one that says how long you were in it. `sudo su` no longer looks frozen (the empty prompts of the persistent shell were
  inherited by the new shell). The commands of brash itself are in the history panel (`Ctrl+R`). `Tab` completes the settings
  after `brash-config`.
- Eight themes: `matrix`, `hacker-green`, `amber-crt`, `cyberpunk-2077`, `tron`, `blade-runner`, `outrun` and `vaporwave`.
- `\q` (load average) and `\J` (temperature) for the bar, and `\X{load}` and `\X{temp}` as graphs.
- `cd`, `pushd`, `rmdir` and `chroot` (and the aliases of them) are offered directories only after them.
- `brash-timer 5m "message"` rings on the bar, in the output and to the terminal (`brash-timer` lists, `brash-timer stop` clears).
- `brash-log` shows the record of what ran (`audit_log = 1`: when, user@host, directory, exit code, time and command, in
  `~/.local/state/brash/audit.log`).
- `brash-alias --host NAME COMMAND` keeps an alias for this machine only (`aliases.HOSTNAME`, next to `aliases`: both can live in one
  repository of dotfiles, and each machine reads its own).
- In the list of `git add`, what git does not know yet shows with less color.

## 0.1.35
- `Tab` after a program offers first the files it is for, then the directories, then the rest: `evince` the PDFs, `mpv` videos and
  audio, `unzip` zips, `python` the `.py`, `gcc` the sources; a text editor (`vim`, `less`, `grep`...) leaves images, archives and
  binaries last, and in them the directories come before the files. An alias counts as what it runs (`alias e=emacs`), and what a program is for goes ahead of what you used with it. About 400 programs are known; `[opens]` in `brash.conf` adds yours or changes one (`evince = "pdf djvu !png"`).

## 0.1.34
- `Alt+S` puts `sudo ` before the line (or takes it off); on an empty line, before the last command, to read it before it runs.
- `!!`, `!$`, `!^`, `!*`, `!-2`, `!git` and `^old^new` are written out on the line when you press `Enter`, and a second `Enter`
  runs them (`history_expand = 0` turns it off).
- `↑` goes first through what was run in this repository or directory, and `Ctrl+R` begins there (`history_scope = "all"` for the old way).
- `Alt+R` chooses one of your recipes. `brash-diff list` numbers the earlier runs of the last command and `brash-diff N` compares with one.
- Searching the output (`Alt+/`) takes a regular expression after `re:`.
- Aliases kept in one window are known in the others (and in their shell) within a second.
- The panels (Tab, `Ctrl+R`, `Alt+P`) fade in; the progress of a command advances smoothly; a message that does not fit moves along
  and stays longer; the cursor can be a block, an underline or a colored letter, and blink or breathe (`cursor_style`, `cursor_blink`);
  the line of the cursor in a command of several lines has its mark lit; a command that took 2 minutes or more ends with a line that says
  when it ended and how long it took (`long_run_mark`).
- A `.cast` has a marker for each command and a pause to read what came out.
- `brash-config` has the new settings (cursor, bar mode, colors, history, progress, questions...), shows the colors of the themes around the
  chosen one, and `p` shows what saving would change in `brash.conf`.
- Fixes: the passphrase asked by a program that has the screen (`ssh`, `ssh-add`) says that it is hidden; the first command no longer arrives
  garbled when the startup files of the shell are slow; the fade of the message includes its rounded ends; `brash-themes` groups the themes
  by background.

## 0.1.33
- The first command no longer arrives garbled (or lost) when the startup files of the persistent shell take time or read the terminal: it is typed once the shell says it is ready.

## 0.1.32
- The message in the bar fades out gradually (its color goes into the terminal's background over 1.2 s), and its rounded ends fade with it.
- `brash-themes` groups the themes: for dark backgrounds, for light backgrounds, and the terminal's own and yours.

## 0.1.31
- `brash-config`: a screen with the settings that are easy to choose, in groups (profile, look, logo, while you type, while it
  runs, history, output, projects, notifications, care, editor and keys), each with an example that changes as you change it;
  the list scrolls. `Enter` writes them all in `brash.conf` at once: the line is changed where it is, a commented one is
  switched on (not repeated), or a new one is added; a copy of the file is kept as `brash.conf.bak-config`. `Esc` with
  changes not saved asks whether to save or discard them. `e` saves and opens `brash.conf` in your editor. `0` gives a setting
  the value brash has when the file says nothing (its line is commented out, not deleted), `D` all of them, `r` as it was.
  `brash-config icons` (or a group) begins there.
- The editor can be chosen among those that are in the PATH and your aliases that run one; the keys of `[keys]` among a few
  alternatives, with a warning when two actions have the same one.
- Profiles (minimal, developer, quiet) set several settings at once, and so do the ones you keep:
  `brash-config export NAME` writes the settings in force to `~/.config/brash/settings/NAME.conf`, and `brash-config import NAME`
  (or a file) writes them in `brash.conf`.
- `brash-config doctor` says what is wrong in `brash.conf` (unknown keys, repeated ones, values that are not valid);
  `brash-config doctor fix` comments out the unknown and the repeated ones, keeping a copy.

## 0.1.30
- `brash-tour` is now a menu, as the theme chooser is: about 35 things brash does in groups, with a demonstration
  playing beside the one you are on, and a short tour of each (`/` narrows, `i` the introduction, `m` back to the menu).
  `brash-tour json` opens a topic at once.
- `border = "rounded" | "double" | "thick"` for the boxes and the lines of the bar; `gradient = "#ff5f87, #5f87ff"`
  paints the bar's lines from one color to the other.
- `block_bar = 1`: a stripe before each command and its result (green or red); `block_time = 1`: the time it ended.
- `zebra = dark | light`: a faint background on every other line of output.
- ERROR, WARN, INFO and DEBUG in logs have their color (`log_colors = 0` turns it off).
- `icons = nerd | emoji`: icons before the files and directories of the completion list.
- The progress line of the bar goes from the accent color to the success color, and understands `[3/10]`,
  `(3/10)` and `Step 3/10`.
- The message on the bar fades before it goes, and the lines of the bar light up when a command of 10 s or more
  ends (`fade = 0` or `animations = 0` turn it off).
- Scrolled back in a long output, marks at the right edge show where its errors and warnings are; a click goes to
  one (`minimap = 0`).
- `brash-session save NAME` / `open NAME` / `list` / `rm NAME`: the directory, the variables you exported and the
  last 20 commands, to come back to.

## 0.1.29
- A fast output no longer takes forever: when a command prints a thousand lines or many screens at once (a build, `cat` of a big
  file), only its end is painted; the lines stay in the history to scroll to or search (`fast_output = 0`
  turns it off). 200 000 lines go from ~24 s to ~1 s.
- Next to the result of a command: how many lines it printed and how many were warnings and errors
  (`run_summary = 0` turns it off).
- A right click on a path, a web address, an IP or a commit of the output shows what can be done with it
  (`link_menu = 0`).
- In the list of `Tab`, a few lines of the one chosen: the log of a branch, a container or a pod, what a process
  is, the top of a script (`chooser_preview = 0`).
- A segment whose output has `prod`, `production` or `live` shows in red, and a command that changes something
  (`kubectl delete`, `terraform apply`, `rm -rf`...) needs a second `Enter` then (`danger` in `[segments]`,
  `danger_confirm = 0`).
- `.brash` in a project: `alias` and `segment` lines that load when you enter it, only after `brash-trust yes`
  (asked again if the file changes). `project_file = 0` ignores it.
- `Ctrl+O` in the search of the output (`Alt+/`) writes `brash-grep TEXT`: only the lines that have it, of the
  whole session, command by command.
- What another window of brash ran is in the arrows and `Ctrl+R` of this one (`history_live = 0`).
- `brash-stats`: the commands you use most, which fail most, which take most time, and which you type again and
  again. `brash-doctor` now also says what the terminal does (colors, copying, mouse, flicker) and how to fix it.
- `animations = 0`: no effect for the logo and a still spinner.

## 0.1.28
- Fixed a crash with output that is not text (`cat /dev/urandom`): coloring what a click copies cut a word in the
  middle of a character. A test now sends random bytes through brash.
- The output no longer makes the bar flicker: new lines scroll only the rows above the bar (scrolling regions),
  and they reach the terminal together with the bar's drawing.

## 0.1.27
- What a click copies is shown in the theme's `path` color (`mark_copyable = 0` turns it off).
- A click on a web address, a path, an e-mail, an IP address, a UUID or a hash in the output copies it, and says so.
- Clicking a command in the history panel (`Ctrl+R`) copies it and says so on the bar; before, the mouse was
  ignored while the panel was open.

## 0.1.26
- `Tab` opens a list in many more places: changed files, stashes, commits, tags, remotes and worktrees of
  `git`; pods, namespaces and contexts of `kubectl`; compose services, images, volumes and networks of
  `docker`; units of `systemctl` and `journalctl -u`; disks for `mount`/`umount`; `export`/`unset`;
  scripts of `package.json`; `make`, `just` and `task` targets; cargo examples, bins and tests; requirement
  files, modules and virtual environments; `tmux` sessions; and pull requests, issues and runs of `gh`.
  What comes from a cluster or a service is kept five seconds. `choosers_skip = kubectl, gh` turns it off
  for some programs.
- `Alt+↑` and `Alt+↓` go through the commands that begin with what is written (`grep` and `Alt+↑`: your last
  greps). `history_up = "up"` and `history_down = "down"` in `[keys]` make the arrows alone do it.
- A single directory is completed without the final `/` when there is nothing to go on to: for `cd`, one with
  no directories inside; for the rest, an empty one.
- `Alt+J` (`jobs` in `[keys]`): the jobs in the background, to bring one to the front, send it behind or end it.
- Searching the output (`Alt+/`): `Tab` and `Shift+Tab` go from command to command, and the bar says in how many
  commands there are matches.

## 0.1.25
- A command that waits for you (`[Y/n]`, a password, `Press Enter`, a menu) shows its question **on the
  bar**, highlighted: the list of answers in color, what you type next to it, the default underlined, and
  at the right what can be answered (`⏎ = Y`). `ask_bar = 0` turns it off.

## 0.1.24
- (The release of 0.1.23 did not get published: what it brought is here, with what follows.)
- **The shell now stays by default** (`persistent_shell = 1`) with bash or zsh: your functions (oh-my-zsh
  is made of them), `source` and jobs work from one command to the next. `persistent_shell = 0` brings
  back one shell for each command.
- oh-my-zsh: the title of the window that it sets after each command is no longer printed as text, the
  aliases (and functions) are completed with `Tab`, and `brash-doctor` says what brash read from your
  shell. Without the persistent shell, a command that is a function of your shell says so.
- `Esc` stops `brash-every` and `brash-watch` even while a run is going.

## 0.1.23
- `Alt+←` / `Alt+→` go back and forward through the directories you went through; `Alt+V` puts an
  environment variable on the line (secrets are not shown). Their keys, and more to come, are in the
  new `[keys]` section of brash.conf.
- `Tab` after `ssh`, `scp`, `sftp`, `rsync` and `mosh` offers the hosts of `~/.ssh/config` and
  `known_hosts`.
- A long command that ends while the terminal is not in front tells you (`notify`, `notify_after`,
  `notify_when`, `notify_command` in `[system]`); `brash-notify COMMAND` asks for it on one command.
- `brash-every [TIME] COMMAND` runs a command again and again and says if the output changed.
- A command you run often is offered as an alias; `brash-alias` keeps, lists and removes them.
- A paste with something dangerous in it (`rm -rf`, `curl … | sh`, `sudo`…) says so and needs a second
  `Enter` (`paste_check = 0` turns it off).

## 0.1.22
- The faint suggestion after the cursor is a neutral gray of the theme, no longer tinted with the
  accent color and dimmed, so it is not mistaken for the command you typed.

## 0.1.21
- `Alt+H` explains the options written on the line, from the manual or `--help`.
- `Tab` after `git switch`/`checkout`/`merge`, `kill` or `docker exec`/`logs`/`stop` opens a list
  of branches, processes or containers with their details (`choosers = 0` turns it off).
- `Alt+Q` while a command runs: write the next one, to run when it ends well.
- `Ctrl`+click on a timestamp, base64, a JWT or `%20` escapes, or `brash-decode`, says what it is.
- `v` on two blocks, or `brash-side`: two outputs side by side.

## 0.1.20
- `| command` works on what the last command printed, without running it again (`|` on a block uses
  that one).
- `Alt+E` opens the errors (`file:line`) of the last output in your editor, one after another.
- `j` on a block, or `brash-json [file]`: JSON as a tree to open, search and take paths from.
- `g` in a table draws a column of numbers as bars.
- `p` on a block, or `brash-pin`, keeps an output above the bar; it follows its command when it
  runs again. `brash-unpin` lets it go.
- `brash-save FILE.sh|.md|.cast`: the marked blocks (`x`), or all that worked, as a script,
  Markdown or an asciinema recording.
- Passwords and tokens are hidden in what is made to share (`hide_secrets = 0` turns it off).
- A long command says how long it usually takes, and how much is left.
- A command run again and again with one word changed is offered as a recipe.
- Saving a command as a picture (`s` on a block, `brash-share`) also copies the SVG, to paste it
  elsewhere.

## 0.1.19
- `brash-tour`: a walk through what brash does, with a little demonstration on each page.

## 0.1.18
- Commands of several lines: `Enter` on an unfinished one goes to the next line (`Alt+Enter`
  anywhere), `↑`/`↓` move in it, pastes keep their lines and the history keeps them whole.
- `Ctrl+X Ctrl+E` edits the line in your editor, and `e` on a block opens its output; `editor` in
  `[system]` chooses it (an alias works).
- `Alt+O` takes a path, hash or number of the output and puts it on the line.
- `t` on a block, or `brash-table [file]`: the output as a table to sort, filter and take cells of.
- The persistent shell also works with zsh, and the errors of its commands no longer show the file
  they were read from.
- In block mode a box lists what each key does.

## 0.1.17
- A persistent shell (`persistent_shell = 1`, bash): variables, functions and `source` stay from
  one command to the next, and `Ctrl+Z`, `fg`, `bg` and `jobs` work.
- The line is colored as you type, with a command that does not exist in the error color
  (`highlight = 0` turns it off).
- `z words` goes to a directory you use, unless you have a `z` of your own.
- After a failure the line offers what you may have meant (a typo, or `sudo`); `→` takes it.
- `Alt+P` or `F1`: a palette of everything brash does, with its keys.
- On a command block, or as commands: compare with its run before (`brash-diff`), save as SVG or
  copy as Markdown (`brash-share`) and run again when files change (`brash-watch`).
- Recipes: `recipe add NAME command with {{holes}}`, filled on the line with `Tab`.

## 0.1.16
- `Tab` completes the options and subcommands of programs (`git che`, `ls --col`, packages,
  services...), asking fish if it is installed (the list then says what each one is), or else
  bash-completion. Your commands still run in your shell. `completion_from` chooses: `auto`,
  `fish`, `bash` or `none`.

## 0.1.15
- `Tab` proposes a match on the line, underlined, with the list floating above it (the bar no longer
  moves). `Backspace` takes the whole proposal away; letters narrow the list; a space or a sign takes
  it and goes after it (`completion_accept`). The list follows what you write.
- The completions you use come first: those of this directory, then those used anywhere.
- `completion_anywhere = 1`: if no name begins with the word, `Tab` finds by the middle of it.
- `Ctrl+R` opens a history panel, searched as you type, with the result, directory, branch, time
  and age of each command (`history_panel = 0` keeps the incremental search).
- Command blocks: `Ctrl+↑` chooses a command to copy its output, edit it or fold it.
- `Alt+/` searches the output.
- `Ctrl`+click opens a file (`src/main.rs:42`) in your editor, or a web address.
- The bar fills up with the progress a command prints (`progress = 0` turns it off).
- New tokens: `\Y`, network traffic, and `\X{cpu}`, small graphs (also `mem`, `net` or a segment).
- `brash --themes` to choose a theme seeing it on your bar, and `brash --import-base16`.

## 0.1.14
- Inside tmux, the window is named after the program brash is running (`◆ emacs`, and `◆ brash`
  while it waits) instead of always `brash`. `tmux_mark` changes the diamond and `tmux_title = 0`
  leaves the name alone. A window you named keeps its name.
- `Ctrl+C` or `Ctrl+\` in a program that has the real terminal (`watch`, `sh -c`, a Python
  prompt...) no longer closes brash.

## 0.1.13
- Progress bars are shown: those of `pacman` and `yay` while they download, and of any program
  that redraws its line with `\r` (before, the line was erased before it could be seen).
- A program can go back up to lines it already printed and write them again, as `pacman` does
  with parallel downloads.

## 0.1.12
- `Shift+Tab` goes through the bars: the modes `full`, `simple`, `minimal`, `empty`; brash still
  starts with the one of `brash.conf`. With completions shown it goes back through them, as
  before. `shift_tab_mode = 0` turns it off.
- Bars of your own: `[bar.NAME]` sections with a `mode` and their `bar_*` prompts; `[bar.full]`
  and the like change a mode. `[style] cycle` chooses what `Shift+Tab` goes through, and `mode`
  can name one of your bars.

## 0.1.11
- When there is a new release that brash is not going to install by itself (installed with cargo
  or a package, or `auto_upgrade = 0`), it says so at startup, faintly and for a few seconds.
  `update_notice = 0` turns it off.
- `brash --autostart` adds to your shells' startup files the lines that start brash, and
  `brash --no-autostart` takes them out: what `install.sh` offers, for a brash installed with
  cargo or a package.

## 0.1.10
- New ways to install: `cargo install brash-cli` (crates.io), and `.deb` and pacman packages in
  every release.
- Only a brash installed by `install.sh` updates itself. One built from source or installed by a
  package manager does not look for updates at startup, and `brash-update` says what is new
  without installing it. Writing `auto_upgrade = 1` in one of those is reported at startup.

## 0.1.9
- `command_preview` is on by default: the faint suggestion after the cursor (what `Tab` would
  complete, or the last similar command of your history). `command_preview = 0` turns it off.

## 0.1.8
- Clicking the output of a custom segment copies it only if the segment is named in the new `copy`
  key of `[segments]` (`copy = "kube load"`). None is copyable by default; 0.1.7 copied all of them.
  A name in `copy` that is not a segment is reported.
- An alias of a built-in command, such as `alias cdb='cd ~/repos'`, now works: brash expands it,
  so it changes brash's directory (before, the shell that ran it changed its own and nothing
  happened). It also works through other aliases and with `&&` after it. Fish aliases are left to fish.
- New built-in commands `pushd [dir]` and `popd`, a stack of directories only inside brash, with
  `+ [dir]` and `-` as short names. They print the stack and are completed like `cd`.

## 0.1.7
- Clicking the private IP (`\i`), the public IP (`\I`), the git tag (`\L`) or the output of a
  custom segment (`\x{name}`) copies it, as the git branch, the remote and the directory
  already did.
- The public IP is asked again as soon as the network changes (a VPN goes up or down, wifi to
  cable...): brash watches the interfaces and their addresses once a second. Before, it kept
  the old address for up to 10 minutes.
- The default git branch in the bar no longer has square brackets around it: `main`, not `[main]`.

## 0.1.6
- The empty row under the bar is gone: the bar ends on the last row of the terminal. The new
  `bottom_margin` in `[style]` (0 to 10, default 0) leaves that many empty rows under it. Several
  completions still get a row of their own while they are shown.

## 0.1.5
- A command that starts with `sudo` is painted bright white on red, as you type it and in the
  line printed when it runs. The colors are the theme keys `sudo` and `sudo_bg`.
- New internal commands: `brash-version` prints the version, and `brash-update` looks for a
  new release, prints what is new and asks before installing it (it replaces `brash-upgrade`,
  which still works). They, and `cd`, `clear`, `exit`, `export` and `unset`, are completed and
  suggested like any other command.
- `brash --update` does the same from any shell.
- `brash-update` does not use the right end of the command line: that place is only for the
  news of the automatic check at startup.

## 0.1.4
- `brash-upgrade` and the check at startup (`auto_upgrade`): look for a newer release and install it.
- Inside tmux the copy for the primary selection also goes through, so the middle button pastes it.

## 0.1.3
- The keyboard goes through untouched to full-screen programs.
- fish aliases are read from their functions.
- The history can live where you say, as long as you say, or nowhere.

## 0.1.2
- brash is licensed under MIT; the Rust version it needs is checked.
- `export` and assignments expand like a shell, or ask one.
- File names are completed the way the shell reads them back.
- A program killed by a signal reports 128 + the signal, as a shell does.
- The history is kept private and short, and free of secrets typed on purpose.
