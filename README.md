<p align="center"><a href="https://brash.qtx.es"><img src="docs/img/readme-head.svg" alt="brash · visit brash.qtx.es" width="560"></a></p>

<h3 align="center">Your shell, with a command bar.</h3>

<p align="center">brash wraps the shell you already use (bash, zsh, fish…) and gives it a bar anchored to the bottom of
the terminal. Output flows above it; the bar knows your directory, your git state, how the last command went,
and what you are likely to type next. Your aliases and tools keep working.</p>

```sh
curl -fsSL https://brash.qtx.es/install.sh | sh
```

<p align="center"><sub>Linux, WSL and macOS · x86-64 and ARM64 · one static binary · no root · MIT or Apache-2.0</sub><br>
<a href="#install">Install</a> · <a href="GUIDE.md">Guide</a> · <a href="https://brash.qtx.es/changelog.html">Changelog</a> · <a href="https://github.com/qtx-es/brash/releases/latest">Releases</a></p>

![brash in use: the bar stays at the bottom while the output scrolls, a click copies the git branch, sudo is painted red, a typo is put right, a command of several lines, command blocks, the output as a table, Alt+O, the tour and several themes](docs/img/demo.gif)

## Features

It is still your shell: your aliases, functions, `source`, jobs and full-screen programs keep working.
brash adds what is around them.

<table>
<tr>
<td width="33%" valign="top"><b>A bar you can shape</b><br><sub>Lines above and below where you type, plus optional rows: user, host, directory, git, CPU, memory, load, the time, or the output of your own commands.</sub></td>
<td width="33%" valign="top"><b>Git at a glance</b><br><sub>Branch, ahead/behind, staged, changed and untracked counts, stashes, the nearest tag, a rebase in progress. A click copies the branch.</sub></td>
<td width="33%" valign="top"><b>Nothing gets lost</b><br><sub>A history panel (<kbd>Ctrl</kbd>+<kbd>R</kbd>) with the result and directory of each command, history by project, and a search of everything printed.</sub></td>
</tr>
<tr>
<td valign="top"><b>Command blocks</b><br><sub><kbd>Ctrl</kbd>+<kbd>↑</kbd> walks through what ran: copy it, fold it, pin it above the bar, compare two outputs side by side.</sub></td>
<td valign="top"><b>Completion that knows your tools</b><br><sub><kbd>Tab</kbd> offers branches, changed files, containers, pods, units, <code>make</code> targets, <code>npm</code> scripts, ssh hosts and pull requests.</sub></td>
<td valign="top"><b>Outputs you can work with</b><br><sub>A sortable table, a chart or a JSON tree. <code>| grep x</code> without running it again; <kbd>Alt</kbd>+<kbd>O</kbd> takes a word of it.</sub></td>
</tr>
<tr>
<td valign="top"><b>Colors as you type</b><br><sub>Commands, paths and options are painted while you write; <code>sudo</code> turns red; a typo is put right after it fails; a dangerous paste asks twice.</sub></td>
<td valign="top"><b>Questions on the bar</b><br><sub>When a command asks <code>[Y/n]</code> or a password, the question moves to the bar, highlighted, with what can be answered.</sub></td>
<td valign="top"><b>Real programs just work</b><br><sub><code>vim</code>, <code>less</code>, <code>htop</code>, <code>ssh</code>, REPLs get the whole terminal. A persistent shell keeps variables, functions and jobs.</sub></td>
</tr>
</table>

<details>
<summary><b>And the rest</b></summary>

* **Four modes**: `full`, `simple`, `minimal` and `empty`, from everything to just the line you type on.
* **Prompts with bash syntax** (`\u`, `\h`, `\w`...) plus dozens more tokens: last command time and status,
  uptime, battery, public/private IP, Python environment, ssh...
* **A palette** of what it can do (`Alt+P`), `Alt+H` to explain the options on the line, recipes with holes,
  `z` to jump between directories, `Alt+Q` to queue the next command.
* **Commands of several lines**, your editor one key away, `Alt+E` through the errors, and the session saved as
  a script, Markdown or a recording, with passwords and tokens hidden.
* **At hand**: `Alt+←`/`Alt+→` through your directories, `Alt+V` for an environment variable, `brash-every`
  repeats a command saying what changed, a long command tells you when it ends, repeated commands are offered
  an alias. The keys can be changed in `[keys]`.
* **Click to copy** the git branch, tag or remote, the directory or the IP addresses; `Ctrl`+click opens a file
  or an address, and decodes timestamps and JWTs.
* **A bar that stays still** (`fixed_bar`): the wheel scrolls only the output, and text dragged with the mouse is
  copied by brash itself in kitty, WezTerm, Alacritty, foot, Ghostty and Windows Terminal, even over `ssh`.
* **Where a shell is expected**: `brash -c 'cmd'`, scripts, stdin and `-l` login shells go to the shell it wraps,
  so `ssh host cmd` works with brash as your login shell.

</details>

## Several bars, one key

<kbd>Shift</kbd>+<kbd>Tab</kbd> changes the bar while you work, keeping what you have typed: through the four
modes, or through bars of your own, one for each thing you do.

![Shift+Tab goes through the four modes, and then through three bars of your own: work, system and focus](docs/img/bars.gif)

```ini
[style]
theme       = "tokyo-night"
mode        = "work"                    # the bar brash starts with
cycle       = "work, system, focus"     # what Shift+Tab goes through
bar_command = "❯ "                      # every bar has it, unless it says otherwise

[bar.work]                              # full mode, the default
bar_above_left  = " \N   \w"
bar_above_right = " \g \b \S \C \U"
bar_under_left  = " \L"
bar_under_right = " \R   \A"

[bar.system]
mode            = "simple"
bar_above_left  = " \h   \u"
bar_above_right = " \P   \F   \k"

[bar.focus]
mode              = "empty"
bar_command       = " \W ❯ "
bar_command_right = " \g"
```

<sub>The icons are plain characters of a <a href="https://www.nerdfonts.com">Nerd Font</a>: use one in your terminal. More in the <a href="GUIDE.md#bars-of-your-own-and-shifttab">guide</a>.</sub>

## 43 themes, and yours

Prompts carry no color codes: every token takes its color from the theme. `brash-themes` shows each one on
your own bar as you move through them, and any base16 scheme becomes a theme in one command.

<table>
<tr>
<td width="33%" align="center"><img src="docs/img/theme-dracula.svg" alt="brash with the dracula theme"><br><sub><code>dracula</code></sub></td>
<td width="33%" align="center"><img src="docs/img/theme-nord.svg" alt="brash with the nord theme"><br><sub><code>nord</code></sub></td>
<td width="33%" align="center"><img src="docs/img/theme-tokyo-night.svg" alt="brash with the tokyo-night theme"><br><sub><code>tokyo-night</code></sub></td>
</tr>
<tr>
<td width="33%" align="center"><img src="docs/img/theme-catppuccin-mocha.svg" alt="brash with the catppuccin-mocha theme"><br><sub><code>catppuccin-mocha</code></sub></td>
<td width="33%" align="center"><img src="docs/img/theme-gruvbox-dark.svg" alt="brash with the gruvbox-dark theme"><br><sub><code>gruvbox-dark</code></sub></td>
<td width="33%" align="center"><img src="docs/img/theme-rose-pine.svg" alt="brash with the rose-pine theme"><br><sub><code>rose-pine</code></sub></td>
</tr>
<tr>
<td width="33%" align="center"><img src="docs/img/theme-kanagawa.svg" alt="brash with the kanagawa theme"><br><sub><code>kanagawa</code></sub></td>
<td width="33%" align="center"><img src="docs/img/theme-synthwave-84.svg" alt="brash with the synthwave-84 theme"><br><sub><code>synthwave-84</code></sub></td>
<td width="33%" align="center"><img src="docs/img/theme-cyberpunk-2077.svg" alt="brash with the cyberpunk-2077 theme"><br><sub><code>cyberpunk-2077</code></sub></td>
</tr>
<tr>
<td width="33%" align="center"><img src="docs/img/theme-outrun.svg" alt="brash with the outrun theme"><br><sub><code>outrun</code></sub></td>
<td width="33%" align="center"><img src="docs/img/theme-matrix.svg" alt="brash with the matrix theme"><br><sub><code>matrix</code></sub></td>
<td width="33%" align="center"><img src="docs/img/theme-solarized-light.svg" alt="brash with the solarized-light theme"><br><sub><code>solarized-light</code></sub></td>
</tr>
</table>

<sub>And 31 more: catppuccin (4) · solarized · gruvbox-light · everforest · ayu · one · github · monokai · night-owl · material · zenburn · amber-crt · tron · blade-runner · vaporwave · …</sub>

## Animations

The logo comes in sliding, typed or line by line. A command that fails glitches on the bar, a light runs along it
when you change directory, and the screen you leave alone fills with falling characters. All off unless you turn
them on (`logo_fx`, `idle_fx`, `error_glitch`, `cd_sweep`), and `animations = 0` stops every one.

![The animations of brash: the logo coming in three ways, a failed command glitching, a light along the bar on cd, and the idle screen with matrix, hex and binary](docs/img/effects.gif)

## Super configurable, and good-looking

Everything lives in one file, `~/.config/brash/brash.conf`, with every option commented and an example: uncomment
what you want, or run `brash-config` and change it with a preview. Prompts with bash syntax plus dozens more tokens,
your own segments, bars and themes, and keys you can change in `[keys]`.

```sh
brash --themes                   # choose a theme, seeing it on your bar
brash --list-prompt-tokens       # every prompt token
brash --dump-config              # the default brash.conf
```

### Bars to copy

Paste one into `brash.conf` (replacing the sections with the same name) and start brash again.

<details>
<summary><b>Developer</b>: repository, git state, nearest tag, how long the last command took</summary>

![Developer](docs/img/bar-developer.svg)

```ini
[style]
theme           = "tokyo-night"
bar_command     = "❯ "
bar_above_left  = " \N   \w"
bar_above_right = " \g \b \S \C \U"
bar_under_left  = " \L"
bar_under_right = " \R   \A"
```
</details>

<details>
<summary><b>System monitor</b>: CPU, memory, processors and uptime</summary>

![System monitor](docs/img/bar-system.svg)

```ini
[style]
theme           = "gruvbox-dark"
bar_command     = " "
bar_above_left  = " \h   \u"
bar_above_right = " \t"
bar_under_left  = " \w"
bar_under_right = " \P   \F   \Q   \k"
```
</details>

<details>
<summary><b>Everything on the lines</b>: the information inside the bar's two lines</summary>

![Everything on the lines](docs/img/bar-lines.svg)

```ini
[style]
theme            = "catppuccin-mocha"
bar_command      = " "
bar_top_left     = "\_\_\u\_\_\_\h\_"
bar_top_right    = "\_\_\D{%d/%m}\_\_\_\A\_"
bar_bottom_left  = "\_\_\w\_"
bar_bottom_right = "\_\_\g\_"
bar_above_left   = ""
bar_above_right  = ""
bar_under_left   = ""
bar_under_right  = ""
```
</details>

<details>
<summary><b>One line</b>: <code>empty</code> mode, with icons in the history and result lines</summary>

![One line](docs/img/bar-one-line.svg)

```ini
[style]
theme             = "rose-pine"
mode              = "empty"
bar_command       = " \W  \g ❯ "
bar_command_right = " \A"
command_history   = " \c"
command_result    = "  \K   \R"
```
</details>

<details>
<summary><b>Your own data</b>: <a href="GUIDE.md#10-custom-segments">custom segments</a> with the output of any command</summary>

![Your own data](docs/img/bar-segments.svg)

```ini
[segments]
files = "ls | wc -l"
todo  = "grep -c . notes.txt"

[style]
theme           = "synthwave-84"
bar_command     = "❯ "
bar_above_left  = " \w"
bar_above_right = " \x{files} files   \x{todo} to do"
bar_under_left  = " \!"
bar_under_right = " \P   \F"
```
</details>

## Install

```sh
curl -fsSL https://brash.qtx.es/install.sh | sh
brash          # and then, inside it: brash-tour
```

The installer downloads the latest release, verifies it, puts it in `~/.local/bin` and creates a commented
`brash.conf`. It needs no root. It finds your shells (bash, zsh, fish, tcsh/csh, nushell, xonsh, elvish,
PowerShell) and, if you say yes, makes brash start with the terminal. The [guide](GUIDE.md#3-using-brash) shows
each thing in motion.

<details>
<summary><b>Packages and binaries</b></summary>

From the [latest release](https://github.com/qtx-es/brash/releases/latest), for x86-64 and ARM64 (each file
has its `.sha256`):

```sh
sudo apt install ./brash_*.deb                         # Debian, Ubuntu...
sudo pacman -U brash-*.pkg.tar.zst                     # Arch...
tar xzf brash-*.tar.gz brash && mv brash ~/.local/bin/ # Linux (static) or macOS
```

Installed this way, brash does not update itself. `brash --autostart` makes it start with your terminal, as the
installer offers (`brash --no-autostart` undoes it).
</details>

<details>
<summary><b>Cargo</b></summary>

With Rust 1.88 or newer (the crate is `brash-cli`, the command is `brash`):

```sh
cargo install brash-cli
```
</details>

<details>
<summary><b>From source</b></summary>

```sh
git clone https://github.com/qtx-es/brash
cd brash && cargo build --release      # target/release/brash
```
</details>

<details>
<summary><b>Uninstall</b></summary>

```sh
curl -fsSL https://brash.qtx.es/uninstall.sh | sh
```

It removes the binary and the lines the installer added to your shells. Your settings and history stay; add
`-s -- --purge` after `sh` to delete them as well.
</details>

## Documentation

**[GUIDE.md](GUIDE.md)** documents everything: the bar and its modes, all the prompt tokens, the history and
result lines, the logo and its animations, themes (and writing your own), custom segments, key bindings,
command-line options and troubleshooting. What changed in each version is in the
[changelog](https://brash.qtx.es/changelog.html).

## Verifying a download

Every file of a release (the archives, the `.deb` and pacman packages, the install scripts) has a signed
[build provenance attestation](https://docs.github.com/en/actions/security-for-github-actions/using-artifact-attestations):
a statement, signed by GitHub with the identity of the workflow run, that the file was built by
`.github/workflows/release.yml` of this repository, from the tagged commit. You need the
[GitHub CLI](https://cli.github.com) and no key:

```sh
gh attestation verify brash-x86_64-unknown-linux-musl.tar.gz --repo qtx-es/brash
```

The `.sha256` next to each file only tells you the download is whole; the attestation tells you where it came
from. The release archives and the packages also carry `THIRD_PARTY_LICENSES`, the licenses of the crates brash is built from.

## License

brash is free software, licensed under either of

* [Apache License, Version 2.0](LICENSE-APACHE)
* [MIT license](LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in brash by you, as
defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

---

<p align="center"><sub><a href="#license">MIT or Apache-2.0</a> · <a href="https://brash.qtx.es">brash.qtx.es</a> · <a href="https://crates.io/crates/brash-cli">crates.io</a> · <a href="https://github.com/qtx-es/brash/issues">Issues</a><br>
brash has been developed with the help of AI.</sub></p>
