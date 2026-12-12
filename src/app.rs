use std::sync::mpsc::SyncSender;
use std::time::Instant;

use ratatui::text::Line;

use crate::builtins::{handle_builtin, BuiltinResult};
use crate::completion::{common_prefix, complete_for_tab, get_word_boundary, warm_command_cache};
use crate::executor::{needs_passthrough, spawn_command, PtyHandle};
use crate::history::should_record;
use crate::line_buffer::{LineBuffer, Output};
use crate::prompt::{command_prompt, get_git_branch, title_prompt, GitInfo, GitState, LastRun, Prompt, PromptCtx};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use crate::ui::{ansi_line, block_lines, header_lines, result_lines};

pub enum BrashEvent {
    PtyOutput(Vec<u8>),
    PtyExit(u32),
    /// the same of the shell that stays (`persistent_shell`)
    ShellOutput(Vec<u8>),
    ShellExit(u32),
}

#[derive(Clone)]
pub struct Block {
    pub cwd: String,
    pub git_branch: Option<String>,
    pub git: GitInfo,
    /// how the command before this one ended (what `\?` shows in its first line)
    pub last: Option<LastRun>,
    pub command: String,
    pub lines: Vec<String>,
    pub exit_code: i32,
    pub duration_ms: u128,
    pub passthrough: bool,
}

/// Raw relay mode: a program inside the PTY took over the screen (alternate screen,
/// e.g. vim, htop, a pager, an AI agent). Its bytes go straight to the terminal.
#[derive(Default)]
pub struct Relay {
    pub active: bool,
    /// Set when relay begins: main clears the bar and positions the cursor.
    pub starting: bool,
    /// Set when the program ended: main restores terminal modes and the bar.
    pub finish: bool,
    pub in_alt: bool,
    /// the program used the alternate screen (else what it printed is on the main one)
    pub used_alt: bool,
    pub app_cursor: bool,
    pub out: Vec<u8>,
    /// what is written before the program begins (the line that says a shell of another user opens)
    pub header: Vec<u8>,
}

const ALT_ENTER: [&[u8]; 3] = [b"\x1b[?1049h", b"\x1b[?1047h", b"\x1b[?47h"];
const ALT_LEAVE: [&[u8]; 3] = [b"\x1b[?1049l", b"\x1b[?1047l", b"\x1b[?47l"];

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn find_last(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

impl Relay {
    /// Track alternate-screen and application-cursor-key state in relayed output.
    fn scan(&mut self, data: &[u8]) {
        let last = |set: &[&[u8]]| set.iter().filter_map(|n| find_last(data, n)).max();
        self.used_alt |= last(&ALT_ENTER).is_some();
        match (last(&ALT_ENTER), last(&ALT_LEAVE)) {
            (Some(e), Some(l)) => self.in_alt = e > l,
            (Some(_), None) => self.in_alt = true,
            (None, Some(_)) => self.in_alt = false,
            _ => {}
        }
        match (find_last(data, b"\x1b[?1h"), find_last(data, b"\x1b[?1l")) {
            (Some(h), Some(l)) => self.app_cursor = h > l,
            (Some(_), None) => self.app_cursor = true,
            (None, Some(_)) => self.app_cursor = false,
            _ => {}
        }
    }
}

pub struct PendingPassthrough {
    /// what was typed (shown in the history line)
    pub command: String,
    /// what the shell runs: the same, or what follows `cd dir &&`
    pub exec: String,
    /// where it was typed (shown) and where it runs
    pub cwd: String,
    pub run_cwd: String,
    pub git_branch: Option<String>,
    pub git: GitInfo,
    pub last: Option<LastRun>,
}

fn percent_of(line: &Line) -> Option<u8> {
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    crate::progress::percent(&text)
}

/// A message under the bar, from when it shows to when it goes.
struct Toast {
    text: String,
    from: Instant,
    until: Instant,
}

/// A locked screen that is asking for the password: what has been typed (it is wiped when it is not needed), when something
/// last arrived, and a check that is on its way.
struct LockPrompt {
    typed: Vec<char>,
    last_input: Instant,
    wrong_until: Option<Instant>,
    checking: Option<std::sync::mpsc::Receiver<bool>>,
}

impl LockPrompt {
    fn wipe(&mut self) {
        self.typed.iter_mut().for_each(|c| *c = '\0');
        self.typed.clear();
    }
}

impl Drop for LockPrompt {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// How long the locked screen waits for the next key before going back to its effect.
const LOCK_PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);

/// How long each effect of the idle screen has the turn, when there are several.
const IDLE_TURN_MS: u64 = 25_000;
/// How long the idle effect takes to go when something is touched.
const IDLE_OUT: std::time::Duration = std::time::Duration::from_millis(400);

pub struct App {
    pub cwd: String,
    /// where `cd -` goes: the directory before the last `cd`
    prev_cwd: Option<String>,
    /// `pushd` / `popd`: the saved directories, the last pushed at the end (only brash has this stack)
    dir_stack: Vec<String>,
    pub git_branch: Option<String>,
    git_info: Arc<Mutex<GitInfo>>,
    /// How the last command ended (for `\?`, `\E` and `\R`).
    pub last: Option<LastRun>,
    git_gen: Arc<AtomicUsize>,
    /// Lines waiting to be written above the live viewport (terminal scrollback).
    pub scrollback: Vec<Line<'static>>,
    /// How many lines at the end of `history` changed after being written (a program went up to
    /// them): they are painted again.
    pub rewritten: usize,
    /// Which lines belong to which command.
    pub blocks: crate::blocks::Blocks,
    /// Everything already written to the screen (capped); used to repaint after a resize.
    pub history: Vec<Line<'static>>,
    /// `fixed_bar`: how many rows up from the end of the history the output is scrolled (0: live).
    pub scroll_off: usize,
    /// `fixed_bar`: brash itself selects (and copies) text dragged with the mouse.
    pub own_selection: bool,
    /// What is selected now (in output rows, see `selection`), and whether the button is down.
    pub selection: Option<crate::selection::Selection>,
    pub selecting: bool,
    /// What the region last painted (only the rows that change are sent again), and the output
    /// row its top row showed. `None` when something else may have drawn there since.
    pub painted: Option<ratatui::buffer::Buffer>,
    /// Where the bar's prompts show something that a click copies (branch, remote, directory):
    /// the cells, and the text. Filled when the bar is drawn.
    pub copyable: std::cell::RefCell<Vec<(ratatui::layout::Rect, String)>>,
    /// The last text brash copied: what the middle button pastes inside brash.
    pub last_copied: Option<String>,
    pub top_end: i64,
    /// While dragging: where the mouse is, since when it has been at the edge (which scrolls the
    /// output by itself), and when it last did.
    pub drag_at: Option<(u16, u16)>,
    pub edge_since: Option<Instant>,
    pub edge_last: Instant,
    pub clicks: crate::selection::Clicks,
    /// A short message for the row under the bar, until the time it carries.
    /// the messages: the first that is in its time shows, the rest wait their turn
    toasts: Vec<Toast>,
    last_hint: Option<Instant>,
    pub pending_clear: bool,
    /// The logo, until it is printed (it can be played as an animation).
    pub banner: Option<Vec<Line<'static>>>,
    /// Problems found at startup, printed right below the logo.
    pub startup_notes: Vec<Line<'static>>,
    pub logo_fx: crate::fx::Fx,
    /// Set to leave brash (`exit [N]`); Ctrl+D leaves with 0.
    pub quit: Option<i32>,
    /// `[system] cmd`, until it is started (right after the logo).
    pub startup_cmd: Option<String>,
    /// The command that runs is the startup one: no header, no result line, not remembered.
    quiet_run: bool,
    /// Drawing the last frame: the bar is left on screen without its cursor block.
    pub exiting: bool,
    pub config: crate::config::Config,
    /// The pending clear is the one done at startup (keeps the banner and scrollback).
    pub startup_clear: bool,
    pub cmd_history: Vec<String>,

    // Input state
    pub input_chars: Vec<char>,
    pub input_cursor: usize,
    pub hist_idx: i64,
    pub saved_input: Vec<char>,
    /// what was written when `↑` began to go through the history (the commands that begin so)
    pub hist_prefix: String,
    /// the order `↑` goes through the history (see `history_order`)
    hist_order: Vec<i64>,

    // Completions
    pub completions: Vec<String>,
    pub completion_idx: usize,
    pub completion_base: usize,
    /// one of the list is on the line (not while it is only following what you write)
    pub completion_chosen: bool,
    /// the list was asked for and the same word is still being written: it comes back whenever
    /// there is something to show
    pub(crate) completion_live: bool,
    /// the word as it was before the list of completions put one in its place (what `Esc` brings back)
    completion_typed: Vec<char>,
    /// what all the matches begin with: it stays on the line when the proposal is taken away
    completion_common: Vec<char>,
    /// what is known of past runs, read when the list opens (to order it)
    completion_runs: Vec<crate::recall::Run>,
    /// what each completion is, when it is known
    pub completion_notes: std::collections::HashMap<String, String>,
    /// the last answer, and the line it was for: writing more of a word only narrows it
    completion_pool: Option<(String, Vec<String>)>,
    /// `Alt+/`: searching the output
    pub find: Option<crate::find::Find>,
    /// how far along the running command says it is, and the lines printed since it said so
    pub progress: Option<u8>,
    /// the percentage as it is drawn: it goes to `progress` smoothly (the percentage, when it was moved)
    progress_shown: std::cell::Cell<(f32, Instant)>,
    progress_age: usize,
    /// `Ctrl+R`: the history panel
    pub recall: Option<crate::recall::Panel>,
    /// What the floating panel showed when it was painted, and the first row it covered.
    pub panel_sig: Option<u64>,
    pub panel_top: Option<u16>,
    /// the command being run: what it is, where and on which branch, to note how it ends
    pending_run: Option<(String, String, Option<String>)>,

    // Running PTY state
    pub pty_handle: Option<PtyHandle>,
    pub running_command: String,
    pub running_cwd: String,
    pub running_branch: Option<String>,
    /// what was known about the repository when the running command started
    pub running_git: GitInfo,
    pub running_start: Instant,
    pub running_line_buffer: LineBuffer,

    /// `persistent_shell`: the shell that runs the commands, and whether it could not start
    pub(crate) session: Option<crate::session::Shell>,
    session_failed: bool,
    /// it was said that there are jobs: leaving again leaves
    jobs_warned: bool,
    /// where the output of the command that runs begins
    pub(crate) running_body: usize,
    /// what the last command, which failed, may have meant
    pub(crate) suggestion: Option<String>,
    pub watch: Option<crate::watch::Watch>,
    pub palette: Option<crate::palette::Palette>,
    /// something to open in the editor (the main loop does it)
    pub edit: Option<crate::editor::Edit>,
    /// a table to show (the main loop does it)
    pub table: Option<crate::table::Table>,
    /// `brash-tour` was asked for: the main loop shows it
    pub tour: bool,
    /// what it was asked for: a topic, or words to narrow the menu
    pub tour_ask: String,
    /// `brash-config` was asked for (with the setting to begin at): the main loop shows it
    pub settings: Option<String>,
    /// text to put in the clipboard, and what to call it (the main loop does it)
    pub clipboard: Option<(&'static str, String)>,
    /// JSON to show (the main loop does it)
    pub json: Option<crate::json::View>,
    /// what a command printed, kept in sight above the bar
    pub pin: Option<crate::actions::Pin>,
    /// the screen has to be painted again (the live area changed)
    pub repaint: bool,
    /// the block `| command` was asked to work on, and the file its output was written to
    pub(crate) pipe_from: Option<usize>,
    pub(crate) pipe_file: Option<std::path::PathBuf>,
    /// how long the running command usually takes, in milliseconds
    usual: Option<u64>,
    /// where `Alt+E` is: the block it goes through, and the place in it
    pub(crate) error_at: Option<(String, usize)>,
    /// the recipes already proposed
    pub(crate) offered: std::collections::HashSet<String>,
    /// what the running command asks and waits for (see `ask`)
    pub(crate) waiting: Option<crate::ask::Ask>,
    /// while a program has the screen (passthrough): what it has written of the line it has not ended, and if
    /// the hint about a hidden answer was given for it
    pub(crate) relay_tail: Vec<u8>,
    pub(crate) relay_hinted: bool,
    /// when the floating panel appeared (it fades in)
    pub(crate) panel_since: Option<Instant>,
    /// the last key (the cursor moves only after a moment without typing)
    pub(crate) typed_at: Instant,
    /// when the running command last wrote
    pub(crate) last_output: Instant,
    /// keys sent to a question whose answer is not shown (to draw them as dots)
    pub(crate) ask_keys: usize,
    /// the terminal is the window in front (while it does not say otherwise)
    pub focused: bool,
    /// bytes for the terminal: a bell, a notification
    pub notice: Vec<u8>,
    /// `brash-notify`: the command that runs tells when it ends, however long it took
    pub(crate) notify_next: bool,
    /// the directories before this one and after it, for `cd_back` and `cd_forward`
    pub(crate) dir_back: Vec<String>,
    pub(crate) dir_forward: Vec<String>,
    /// going back or forward: that `cd` is not a new place
    pub(crate) moving: bool,
    /// what is on the line was pasted, and it has been warned about
    pub(crate) paste_pending: bool,
    pub(crate) paste_warned: bool,
    /// the command that was asked about for a dangerous context: the same one is then run
    pub(crate) danger_asked: Option<String>,
    /// lines of a fast output that were kept in the history without being painted
    pub(crate) held_lines: usize,
    /// the variables brash started with, to know what was exported since (`brash-session`)
    pub(crate) env_at_start: Vec<(String, String)>,
    /// until when the bar's lines are lit: a long command just ended
    flash_until: Option<Instant>,
    /// when the screen was last touched (a key, the mouse): the idle effect waits for this
    pub last_activity: Instant,
    /// since when the idle effect shows, since when it fades out, and if only Enter ends it
    idle_since: Option<Instant>,
    idle_out: Option<Instant>,
    pub idle_locked: bool,
    /// the password being asked of the locked screen
    lock: Option<LockPrompt>,
    /// `brash-timer`: when each one rings, and what it says
    pub timers: Vec<(Instant, String)>,
    /// the bar shakes until then (a command failed), and began at
    glitch_at: Option<Instant>,
    /// the command that failed, on one line: the glitch is drawn where it was shown
    pub glitch_cmd: String,
    /// a light runs along the bar since then (the directory changed)
    sweep_at: Option<Instant>,
    /// the next line of output is one of the striped ones (`zebra`)
    stripe: bool,
    /// the running command has printed a diff (see `look::syntax`)
    in_diff: bool,
    /// the history file as it was when last read or written, and when it was last looked at
    history_stamp: Option<(std::time::SystemTime, u64)>,
    history_looked: Instant,
    /// the file of aliases as it was when last looked at
    aliases_stamp: Option<(std::time::SystemTime, u64)>,
    /// the `.brash` in use: where it is, and its fingerprint
    pub(crate) project_in_use: Option<(std::path::PathBuf, String)>,
    /// the aliases it brought to the shell that stays, to take away when it is left
    project_aliases: Vec<String>,
    /// `Alt+H`: what the options on the line do
    pub explain: Option<crate::explain::Explain>,
    /// the line as it was when `Tab` opened a list of branches, processes or containers
    pub(crate) chooser_saved: Option<(Vec<char>, usize)>,
    /// `Alt+Q`: the command being written while another runs, and those waiting for it to end
    pub typing_next: Option<String>,
    pub queue: Vec<String>,
    /// the block chosen to be put next to another, and the view to show (the main loop does it)
    pub(crate) side_from: Option<usize>,
    pub side: Option<crate::side::View>,

    // Passthrough pending (checked in main loop after draw)
    pub pending_passthrough: Option<PendingPassthrough>,
    /// `command_preview = 1`: what Tab would add to the line, worked out in the background.
    preview: std::sync::Arc<std::sync::Mutex<PreviewState>>,
    pub relay: Relay,
    pub ed: crate::keys::EditState,

    pub term_rows: u16,
    pub term_cols: u16,

    pub spinner_frame: usize,
    pub last_spinner_tick: Instant,

    event_tx: SyncSender<BrashEvent>,
}

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// The answer for one line of input (`line` + `cwd`), and whether a worker is on it.
#[derive(Default)]
struct PreviewState {
    line: String,
    cwd: String,
    rest: String,
    busy: bool,
}

/// What to suggest after the cursor of `chars`: the rest of the only match, or the start the
/// matches have in common, or (when they have nothing more in common) the last command of
/// the history that began like the line, or the first match.
/// Empty when there is nothing to add.
/// Where this brash is (to run it again with `--update`).
fn own_path() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| "brash".to_string())
}

fn preview_rest(chars: &[char], cursor: usize, cwd: &str, history: &[String]) -> String {
    let found = crate::completion::complete(chars, cursor, cwd);
    let start = crate::completion::get_word_boundary(chars, cursor);
    let typed: String = chars[start..cursor].iter().collect();
    let common = if found.len() == 1 { found[0].clone() } else { crate::completion::common_prefix(&found) };
    let rest = common.strip_prefix(typed.as_str()).unwrap_or("");
    if !rest.is_empty() {
        return rest.to_string();
    }
    // nothing more in common (`ca` → cal, capsh, cargo...): the last command that began like
    // this line, and otherwise the first match
    let line: String = chars[..cursor].iter().collect();
    if let Some(h) = history.iter().rev().find(|h| h.len() > line.len() && h.starts_with(line.as_str()) && !h.contains('\n')) {
        return h[line.len()..].to_string();
    }
    match found.first() {
        Some(first) if found.len() > 1 => first.strip_prefix(typed.as_str()).unwrap_or("").to_string(),
        _ => String::new(),
    }
}

impl App {
    /// Keep the preview up to date (call once per turn of the main loop). The work runs on
    /// its own thread, so a slow completion (fish) never makes typing wait.
    pub fn update_preview(&mut self) {
        if !self.config.preview || !self.preview_wanted() {
            return;
        }
        let line: String = self.input_chars.iter().collect();
        let mut st = self.preview.lock().unwrap_or_else(|e| e.into_inner());
        if st.busy || (st.line == line && st.cwd == self.cwd) {
            return;
        }
        st.busy = true;
        drop(st);
        let (chars, cwd, slot) = (self.input_chars.clone(), self.cwd.clone(), self.preview.clone());
        let history: Vec<String> = self.cmd_history.iter().rev().take(1000).rev().cloned().collect();
        std::thread::spawn(move || {
            let rest = preview_rest(&chars, chars.len(), &cwd, &history);
            let mut st = slot.lock().unwrap_or_else(|e| e.into_inner());
            *st = PreviewState { line: chars.iter().collect(), cwd, rest, busy: false };
        });
    }

    /// The preview is only for a command being typed, with the cursor at its end.
    fn preview_wanted(&self) -> bool {
        !self.is_running()
            && self.ed.search.is_none()
            && self.completions.is_empty()
            && self.input_cursor == self.input_chars.len()
            && self.input_chars.rsplit(|&c| c == '\n').next().is_some_and(|line| line.iter().any(|c| !c.is_whitespace()))
    }

    /// `→`, `End`, `Ctrl+E` and `Ctrl+F` at the end of the line take the faint text as typed.
    /// Returns false (and does nothing) when there is none.
    pub(crate) fn accept_preview(&mut self) -> bool {
        let rest = self.preview_text();
        if rest.is_empty() {
            return false;
        }
        self.input_chars.extend(rest.chars());
        self.input_cursor = self.input_chars.len();
        true
    }

    /// The faint text to show after the cursor (empty if there is none for this very line).
    pub fn preview_text(&self) -> String {
        if let Some(meant) = &self.suggestion {
            if self.input_chars.is_empty() && !self.is_running() && self.ed.search.is_none() && self.completions.is_empty() {
                return meant.clone();
            }
        }
        if !self.config.preview || !self.preview_wanted() {
            return String::new();
        }
        let line: String = self.input_chars.iter().collect();
        let st = self.preview.lock().unwrap_or_else(|e| e.into_inner());
        if st.cwd != self.cwd {
            return String::new();
        }
        if st.line == line {
            return st.rest.clone();
        }
        // while the answer for the new line is on its way, keep showing the old one, shortened
        // by what was just typed (so the faint text does not blink between two letters)
        match line.strip_prefix(st.line.as_str()).and_then(|typed| st.rest.strip_prefix(typed)) {
            Some(rest) if !st.line.is_empty() => rest.to_string(),
            _ => String::new(),
        }
    }

    pub fn new(term_cols: u16, term_rows: u16, tx: SyncSender<BrashEvent>) -> Self {
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".to_string());
        let git_branch = get_git_branch(&cwd);
        warm_command_cache();

        let (cfg, mut problems) = crate::config::load_full();
        let cmd_history = crate::history::Store::new(cfg.history_file.as_deref(), cfg.history_size).load();
        // the shell must be known before anything runs it (the alias lookup does)
        problems.extend(crate::executor::init_shell(cfg.shell.as_deref()));
        crate::editor::configure(cfg.editor.as_deref());
        crate::segments::init(&cfg.segments, cfg.segment_ttl, &cfg.segment_copy);
        crate::segments::set_danger(&cfg.segment_danger);
        crate::look::set(cfg.look);
        crate::kinds::set_user(cfg.opens.clone());
        crate::executor::warm_aliases();
        if cfg.auto_upgrade && crate::upgrade::self_updates() {
            crate::upgrade::start_auto();
        } else if cfg.update_notice {
            crate::upgrade::start_check();
        }
        // said only if it was asked for: it is also the default
        if let Some(line) = cfg.auto_upgrade_line.filter(|_| !crate::upgrade::self_updates()) {
            problems.push(crate::upgrade::cannot_update(line));
        }
        problems.extend(crate::theme::init(cfg.theme.as_deref(), &cfg.colors));
        let (banner_lines, banner_problems) = crate::banner::startup_lines(&cfg, &cwd, git_branch.as_deref());
        problems.extend(banner_problems);
        // Every problem found in the configuration is told, below the logo, in the theme's
        // warning color so that it is seen.
        let warn = ratatui::style::Style::default().fg(crate::theme::colors().warn);
        let startup_notes: Vec<Line<'static>> =
            problems.into_iter().map(|w| Line::from(ratatui::text::Span::styled(w, warn))).collect();
        let cfg_startup = cfg.startup_cmd.clone();
        let logo_fx = match cfg.logo_fx.as_deref().map(crate::fx::Fx::parse) {
            // no movement asked for
            _ if !cfg.animations => crate::fx::Fx::None,
            // not configured: slide in from the left
            None => crate::fx::Fx::Scroll,
            Some(Some(fx)) => fx,
            // an unknown name was already reported when the file was read
            Some(None) => crate::fx::Fx::None,
        };
        let app = Self {
            config: cfg.clone(),
            cwd,
            prev_cwd: None,
            dir_stack: Vec::new(),
            git_branch,
            git_info: Arc::new(Mutex::new(GitInfo::default())),
            last: None,
            git_gen: Arc::new(AtomicUsize::new(0)),
            scrollback: Vec::new(),
            rewritten: 0,
            blocks: Default::default(),
            startup_notes,
            history: Vec::new(),
            scroll_off: 0,
            own_selection: cfg.fixed_bar
                && match cfg.selection {
                    crate::config::SelectionMode::On => true,
                    crate::config::SelectionMode::Off => false,
                    crate::config::SelectionMode::Auto => crate::selection::osc52_supported(&|k| match k {
                        // (only asked inside tmux: what it is told to do with a copy)
                        "@tmux set-clipboard" => std::process::Command::new("tmux")
                            .args(["show-options", "-gv", "set-clipboard"])
                            .output()
                            .ok()
                            .and_then(|o| String::from_utf8(o.stdout).ok()),
                        _ => std::env::var(k).ok(),
                    }),
                },
            selection: None,
            selecting: false,
            painted: None,
            copyable: Default::default(),
            last_copied: None,
            top_end: 0,
            drag_at: None,
            edge_since: None,
            edge_last: Instant::now(),
            clicks: Default::default(),
            toasts: Vec::new(),
            last_hint: None,
            pending_clear: true,
            banner: if banner_lines.is_empty() { None } else { Some(banner_lines) },
            logo_fx,
            quit: None,
            startup_cmd: cfg_startup,
            quiet_run: false,
            exiting: false,
            startup_clear: true,
            cmd_history,
            input_chars: Vec::new(),
            input_cursor: 0,
            hist_idx: -1,
            saved_input: Vec::new(),
            hist_prefix: String::new(),
            hist_order: Vec::new(),
            completions: Vec::new(),
            completion_idx: 0,
            completion_base: 0,
            completion_typed: Vec::new(),
            completion_common: Vec::new(),
            completion_runs: Vec::new(),
            completion_notes: Default::default(),
            completion_pool: None,
            completion_chosen: false,
            completion_live: false,
            recall: None,
            panel_sig: None,
            panel_top: None,
            pending_run: None,
            find: None,
            progress: None,
            progress_shown: std::cell::Cell::new((0.0, Instant::now())),
            progress_age: 0,
            pty_handle: None,
            session: None,
            session_failed: false,
            jobs_warned: false,
            running_body: 0,
            suggestion: None,
            watch: None,
            palette: None,
            edit: None,
            table: None,
            tour: false,
            tour_ask: String::new(),
            settings: None,
            clipboard: None,
            json: None,
            pin: None,
            repaint: false,
            pipe_from: None,
            pipe_file: None,
            usual: None,
            error_at: None,
            offered: Default::default(),
            waiting: None,
            relay_tail: Vec::new(),
            relay_hinted: false,
            panel_since: None,
            typed_at: Instant::now(),
            last_output: Instant::now(),
            ask_keys: 0,
            focused: true,
            notice: Vec::new(),
            notify_next: false,
            dir_back: Vec::new(),
            dir_forward: Vec::new(),
            moving: false,
            paste_pending: false,
            paste_warned: false,
            danger_asked: None,
            held_lines: 0,
            env_at_start: std::env::vars().collect(),
            flash_until: None,
            last_activity: Instant::now(),
            idle_since: None,
            idle_out: None,
            idle_locked: false,
            lock: None,
            timers: Vec::new(),
            glitch_at: None,
            glitch_cmd: String::new(),
            sweep_at: None,
            stripe: false,
            in_diff: false,
            history_stamp: None,
            history_looked: Instant::now(),
            aliases_stamp: crate::aliases::stamp(),
            project_in_use: None,
            project_aliases: Vec::new(),
            explain: None,
            chooser_saved: None,
            typing_next: None,
            queue: Vec::new(),
            side_from: None,
            side: None,
            running_command: String::new(),
            running_cwd: String::new(),
            running_branch: None,
            running_git: GitInfo::default(),
            running_start: Instant::now(),
            running_line_buffer: LineBuffer::default(),
            pending_passthrough: None,
            preview: Default::default(),
            relay: Relay::default(),
            ed: Default::default(),
            term_rows,
            term_cols,
            spinner_frame: 0,
            last_spinner_tick: Instant::now(),
            event_tx: tx,
        };
        app.refresh_git_state();
        app
    }

    pub fn git_state(&self) -> GitState {
        self.git_info.lock().unwrap_or_else(|e| e.into_inner()).state
    }

    /// What is known about the repository (a snapshot; it is refreshed in the background).
    pub fn git_info(&self) -> GitInfo {
        self.git_info.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Recompute the repository information in the background (the latest request wins);
    /// `git status` can take a while in a big repository.
    pub fn refresh_git_state(&self) {
        let gen = self.git_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let (slot, gens, cwd) = (self.git_info.clone(), self.git_gen.clone(), self.cwd.clone());
        std::thread::spawn(move || {
            // a newer request makes this one pointless: stop between two `git` calls
            let info = crate::git::gather_while(&cwd, &|| gens.load(Ordering::SeqCst) == gen);
            if gens.load(Ordering::SeqCst) == gen {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = info;
            }
        });
    }

    fn prompt_ctx(&self) -> PromptCtx<'_> {
        PromptCtx {
            command: None,
            cwd: &self.cwd,
            history_len: self.cmd_history.len(),
            git_branch: self.git_branch.as_deref(),
            git_state: self.git_state(),
            git: self.git_info(),
            last: self.last,
            in_result: false,
        }
    }

    /// Prompt before the typed command (`bar_command`, or the default `$`/`#`).
    pub fn bar_prompt(&self) -> Prompt {
        command_prompt(&self.prompt_ctx(), &self.config)
    }

    /// Rows just above the bar and just below it: left/center/right of each.
    pub fn bar_around(&self) -> [Option<Prompt>; 6] {
        let (c, x) = (&self.config, self.prompt_ctx());
        [
            title_prompt(&c.bar_above_left, &x),
            title_prompt(&c.bar_above_center, &x),
            title_prompt(&c.bar_above_right, &x),
            title_prompt(&c.bar_under_left, &x),
            title_prompt(&c.bar_under_center, &x),
            title_prompt(&c.bar_under_right, &x),
        ]
    }

    /// Does the bar have a row above its top line / below its bottom line? (Decided by the
    /// configuration, not by what the prompts expand to, so the bar does not jump around.)
    pub fn has_above_row(&self) -> bool {
        let c = &self.config;
        c.mode != crate::config::Mode::Empty
            && [&c.bar_above_left, &c.bar_above_center, &c.bar_above_right].iter().any(|p| p.as_deref().is_some_and(|s| !s.trim().is_empty()))
    }

    pub fn has_under_row(&self) -> bool {
        let c = &self.config;
        c.mode == crate::config::Mode::Full
            && [&c.bar_under_left, &c.bar_under_center, &c.bar_under_right].iter().any(|p| p.as_deref().is_some_and(|s| !s.trim().is_empty()))
    }

    /// What goes at the right end of the line where you type.
    pub fn bar_command_right(&self) -> Option<Prompt> {
        title_prompt(&self.config.bar_command_right, &self.prompt_ctx())
    }

    /// Prompts on the bar's border lines: top left/center/right, bottom left/center/right.
    pub fn bar_titles(&self) -> [Option<Prompt>; 6] {
        let (c, x) = (&self.config, self.prompt_ctx());
        [
            title_prompt(&c.bar_top_left, &x),
            title_prompt(&c.bar_top_center, &x),
            title_prompt(&c.bar_top_right, &x),
            title_prompt(&c.bar_bottom_left, &x),
            title_prompt(&c.bar_bottom_center, &x),
            title_prompt(&c.bar_bottom_right, &x),
        ]
    }

    pub fn is_running(&self) -> bool {
        self.pty_handle.is_some()
    }

    /// A command is running that started a moment ago.
    pub fn just_started(&self) -> bool {
        self.is_running() && self.running_start.elapsed() < std::time::Duration::from_millis(200)
    }

    /// What the bar says of how long the running command has left, going by other times.
    pub fn eta_text(&self) -> Option<String> {
        let usual = self.usual.filter(|_| self.is_running())?;
        Some(crate::progress::estimate(usual, self.running_start.elapsed().as_millis() as u64))
    }

    pub fn spinner_char(&self) -> &str {
        // (still: it does not turn)
        if !self.config.animations {
            return "…";
        }
        SPINNER_FRAMES[self.spinner_frame % SPINNER_FRAMES.len()]
    }

    /// A message on the row under the bar for a few seconds.
    pub fn show_toast(&mut self, text: impl Into<String>) {
        use std::time::Duration;
        let (text, now) = (text.into(), Instant::now());
        self.toasts.retain(|t| t.until > now);
        // the same thing said again is not said twice
        if let Some(t) = self.toasts.iter_mut().find(|t| t.text == text) {
            t.until = t.until.max(now + Duration::from_secs(3));
            return;
        }
        // one that is up gives way after a moment, so that the new one is not kept waiting
        for t in self.toasts.iter_mut() {
            t.until = t.until.min((t.from + Duration::from_millis(1200)).max(now + Duration::from_millis(300)));
        }
        // (no more than three wait: the oldest of them goes)
        if self.toasts.len() >= 3 {
            self.toasts.remove(0);
        }
        let from = self.toasts.last().map_or(now, |t| t.until.max(now));
        // a long one stays for the time to read it (and to move along, if it does not fit)
        let extra = text.chars().count().saturating_sub(40).min(120) as u64 * 60;
        self.toasts.push(Toast { text, from, until: from + Duration::from_millis(4000 + extra) });
    }

    /// How long the message that shows has been up, if it is long (it moves along when it does not fit).
    pub fn toast_age(&self) -> Option<u64> {
        let now = Instant::now();
        let t = self.toasts.iter().find(|t| t.from <= now && now < t.until)?;
        (t.text.chars().count() > 30).then(|| now.saturating_duration_since(t.from).as_millis() as u64)
    }

    /// How many messages wait behind the one that shows.
    pub fn toasts_waiting(&self) -> usize {
        let now = Instant::now();
        self.toasts.iter().filter(|t| t.from > now).count()
    }

    /// How lit the bar's lines are while a long command runs, from 0 to 1 in steps (they glow slowly,
    /// a breath every 2.4 seconds), if they should.
    pub fn breath(&self) -> Option<f32> {
        let look = crate::look::get();
        if !(look.breathe && look.fade && self.config.animations && self.is_running()) {
            return None;
        }
        let ms = self.running_start.elapsed().as_millis() as u64;
        // (not for the first two seconds: short commands do not need it)
        if ms < 2000 {
            return None;
        }
        let phase = (ms % 2400) as f32 / 2400.0;
        let level = (1.0 - (phase * std::f32::consts::TAU).cos()) / 2.0;
        Some((level * 8.0).round() / 8.0)
    }

    /// How long the running command has been running, once it is worth saying.
    pub fn run_timer_text(&self) -> Option<String> {
        if !crate::look::get().run_timer || !self.is_running() || self.waiting.is_some() {
            return None;
        }
        let secs = self.running_start.elapsed().as_secs();
        (secs >= 3).then(|| crate::progress::time(secs * 1000))
    }

    /// The lines of the bar are lit (a long command just ended).
    /// May something fill the empty screen now: it is wanted, and nothing else has it.
    fn idle_possible(&self) -> bool {
        let look = crate::look::get();
        !look.idle_fx.is_off()
            && self.config.animations
            && self.config.fixed_bar
            && !self.relay.active
            && !self.exiting
            && !self.is_running()
            && self.recall.is_none()
            && self.completions.is_empty()
            && self.palette.is_none()
            && self.explain.is_none()
    }

    /// Begin the effect of the idle screen when nothing was touched for `idle_after` seconds, and end it (it fades) when
    /// something is, unless it is locked.
    pub fn tick_idle(&mut self) {
        let look = crate::look::get();
        let now = Instant::now();
        let Some(since) = self.idle_since else {
            if self.idle_possible() && self.last_activity.elapsed().as_secs() >= u64::from(look.idle_after) {
                (self.idle_since, self.idle_out, self.idle_locked) = (Some(now), None, look.idle_lock);
            }
            return;
        };
        if !self.idle_possible() {
            (self.idle_since, self.idle_out, self.idle_locked, self.lock) = (None, None, false, None);
        } else if self.idle_locked {
            self.tick_lock();
        } else if self.idle_out.is_none() && !self.idle_locked && self.last_activity > since {
            self.idle_out = Some(now);
        } else if self.idle_out.is_some_and(|t| t.elapsed() >= IDLE_OUT) {
            (self.idle_since, self.idle_out) = (None, None);
        }
    }

    /// A key or the mouse on the locked screen: it asks for the password (or, where it cannot be checked, Enter takes
    /// the lock away).
    pub fn lock_input(&mut self, event: &crossterm::event::Event) {
        use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
        let key = match event {
            Event::Key(k) if k.kind == KeyEventKind::Release => return,
            Event::Key(k) => Some(*k),
            _ => None,
        };
        if !crate::lock::available() {
            if key.is_some_and(|k| k.code == KeyCode::Enter) {
                self.unlock_idle();
            }
            return;
        }
        let now = Instant::now();
        let prompt = self.lock.get_or_insert_with(|| LockPrompt { typed: Vec::new(), last_input: now, wrong_until: None, checking: None });
        prompt.last_input = now;
        // (while the password is being checked, or the answer is on the screen, what comes is not taken)
        if prompt.checking.is_some() || prompt.wrong_until.is_some() {
            return;
        }
        let Some(k) = key else { return };
        match k.code {
            KeyCode::Enter if !prompt.typed.is_empty() => {
                let password: String = prompt.typed.iter().collect();
                prompt.wipe();
                let (tx, rx) = std::sync::mpsc::channel();
                prompt.checking = Some(rx);
                std::thread::spawn(move || {
                    let mut password = password;
                    let ok = crate::lock::user().is_some_and(|u| crate::lock::check(&u, &password));
                    // (what was typed is not left in memory longer than it is needed)
                    unsafe { password.as_bytes_mut().fill(0) };
                    let _ = tx.send(ok);
                });
            }
            KeyCode::Backspace => {
                prompt.typed.pop();
            }
            KeyCode::Esc => self.lock = None,
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => prompt.wipe(),
            KeyCode::Char(c) if !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => prompt.typed.push(c),
            _ => {}
        }
    }

    /// The locked screen: the answer to the password, and the end of the patience (two seconds without input).
    fn tick_lock(&mut self) {
        let now = Instant::now();
        let Some(prompt) = self.lock.as_mut() else { return };
        if let Some(rx) = &prompt.checking {
            match rx.try_recv() {
                Ok(true) => {
                    self.lock = None;
                    self.unlock_idle();
                }
                Ok(false) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    prompt.checking = None;
                    prompt.wrong_until = Some(now + std::time::Duration::from_millis(1500));
                    prompt.last_input = now;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        } else if prompt.wrong_until.is_some_and(|t| t <= now) {
            prompt.wrong_until = None;
            prompt.last_input = now;
        } else if prompt.wrong_until.is_none() && prompt.last_input.elapsed() >= LOCK_PATIENCE {
            // nobody is there: back to the effect (what was typed is forgotten)
            self.lock = None;
        }
    }

    /// What the locked screen says in its box, if it has one: the password as dots, or how it went.
    fn lock_text(&self) -> Option<(String, bool)> {
        let p = self.lock.as_ref()?;
        Some(if p.checking.is_some() {
            ("checking…".to_string(), false)
        } else if p.wrong_until.is_some() {
            ("wrong password".to_string(), true)
        } else {
            ("•".repeat(p.typed.len().min(24)), false)
        })
    }

    /// Enter, or the right password, on a locked screen: the effect goes away.
    pub fn unlock_idle(&mut self) {
        self.lock = None;
        self.idle_locked = false;
        self.last_activity = Instant::now();
        self.idle_out.get_or_insert_with(Instant::now);
    }

    /// The idle effect as it is now, if there is one: what, which frame and how visible.
    pub fn idle_view(&self) -> Option<crate::fx::IdleView> {
        let since = self.idle_since?;
        let look = crate::look::get();
        let kinds = look.idle_fx.kinds();
        if kinds.is_empty() {
            return None;
        }
        let ms = since.elapsed().as_millis() as u64;
        let turn = ms / IDLE_TURN_MS;
        let kind = kinds[(turn % kinds.len() as u64) as usize];
        // in at the start, out at the end, and a dip when it is another one's turn
        let mut level = (ms as f32 / 800.0).min(1.0);
        if kinds.len() > 1 {
            let into = (ms % IDLE_TURN_MS) as f32;
            level = level.min((into.min(IDLE_TURN_MS as f32 - into) / 500.0).min(1.0));
        }
        if let Some(out) = self.idle_out {
            level = level.min(1.0 - out.elapsed().as_millis() as f32 / IDLE_OUT.as_millis() as f32);
        }
        // (in steps: the screen is painted again when it changes)
        let level = (level.clamp(0.0, 1.0) * 16.0).round() / 16.0;
        Some(crate::fx::IdleView { kind, frame: (ms / 80) as u32, level, colors: crate::fx::palette(look.idle_color), density: look.idle_density, locked: self.idle_locked, asks: crate::lock::available(), prompt: self.lock_text() })
    }

    /// How much the bar shakes (1.0 down to 0.0) and the frame of it, after a failure (`error_glitch`).
    pub fn glitch_state(&self) -> Option<(f32, u32)> {
        let ms = self.glitch_at?.elapsed().as_millis();
        (ms < 500).then(|| (1.0 - ms as f32 / 500.0, (ms / 45) as u32))
    }

    /// How far the light has got along the bar (0.0 to 1.0), when the directory just changed (`cd_sweep`).
    pub fn sweep_state(&self) -> Option<f32> {
        let ms = self.sweep_at?.elapsed().as_millis();
        (ms < 450).then(|| (ms / 30) as f32 * 30.0 / 450.0)
    }

    pub fn flash_active(&self) -> bool {
        self.flash_until.is_some_and(|t| Instant::now() < t)
    }

    /// How lit the message still is while it fades out (1: whole, 0: gone), over its last 1.2 s;
    /// `None` when it is not fading.
    pub fn toast_level(&self) -> Option<f32> {
        const FADE: u128 = 1200;
        let now = Instant::now();
        let current = self.toasts.iter().find(|t| t.from <= now && now < t.until)?;
        let left = current.until.saturating_duration_since(now).as_millis();
        (crate::look::get().fade && self.config.animations && left < FADE).then(|| left as f32 / FADE as f32)
    }

    /// The progress as it is drawn: it goes towards the real one, a little at each look (`None`: no progress).
    pub fn progress_shown(&self) -> Option<f32> {
        let (now, (cur, at)) = (Instant::now(), self.progress_shown.get());
        let Some(target) = self.progress.filter(|_| self.is_running()).map(f32::from) else {
            self.progress_shown.set((0.0, now));
            return None;
        };
        if !(crate::look::get().fade && self.config.animations) {
            self.progress_shown.set((target, now));
            return Some(target);
        }
        let dt = now.saturating_duration_since(at).as_secs_f32().min(0.5);
        let mut next = cur + (target - cur) * (1.0 - (-dt / 0.22).exp());
        if (target - next).abs() < 0.15 {
            next = target;
        }
        self.progress_shown.set((next, now));
        Some(next)
    }

    /// The drawn progress has not got to the real one yet.
    pub fn progress_moving(&self) -> bool {
        self.progress.is_some() && self.progress_shown().zip(self.progress).is_some_and(|(s, p)| (s - f32::from(p)).abs() > 0.01)
    }

    /// How lit the cursor of the line is (`None`: it is still). It moves after half a second without typing.
    pub fn cursor_level(&self) -> Option<f32> {
        use crate::look::Blink;
        let look = crate::look::get();
        if look.cursor_blink == Blink::Still || !self.config.animations || self.is_running() || self.exiting {
            return None;
        }
        let idle = self.typed_at.elapsed().as_millis() as u64;
        if idle < 500 {
            return None;
        }
        let t = idle - 500;
        Some(match look.cursor_blink {
            Blink::Blinking => {
                if (t / 530).is_multiple_of(2) { 1.0 } else { 0.0 }
            }
            _ => {
                let wave = (1.0 - ((t % 1800) as f32 / 1800.0 * std::f32::consts::TAU).cos()) / 2.0;
                ((0.25 + 0.75 * wave) * 8.0).round() / 8.0
            }
        })
    }

    /// How much of its colors the floating panel has while it fades in (`None`: all of them).
    pub fn panel_level(&self) -> Option<f32> {
        const FADE: u128 = 170;
        let since = self.panel_since?;
        let ms = since.elapsed().as_millis();
        (crate::look::get().fade && self.config.animations && ms < FADE).then(|| ms as f32 / FADE as f32)
    }

    /// The message, while it lasts.
    pub fn toast_text(&self) -> Option<&str> {
        let now = Instant::now();
        self.toasts.iter().find(|t| t.from <= now && now < t.until).map(|t| t.text.as_str())
    }

    /// Tell how to select text when the mouse tried and brash does not do it (`select_hint`),
    /// at most every 30 seconds so that it does not get in the way of someone who is dragging.
    pub fn show_select_hint(&mut self, text: &str) {
        let now = Instant::now();
        if !self.config.select_hint || self.last_hint.is_some_and(|t| now.duration_since(t).as_secs() < 30) {
            return;
        }
        self.last_hint = Some(now);
        self.show_toast(text);
    }

    pub fn tick_spinner(&mut self) {
        let now = Instant::now();
        if self.config.animations && now.duration_since(self.last_spinner_tick).as_millis() >= 80 {
            self.spinner_frame = (self.spinner_frame + 1) % SPINNER_FRAMES.len();
            self.last_spinner_tick = now;
        }
    }

    pub fn set_cwd(&mut self, new_cwd: String) {
        if new_cwd != self.cwd {
            if !self.cwd.is_empty() && !self.moving {
                if self.dir_back.last() != Some(&self.cwd) {
                    self.dir_back.push(self.cwd.clone());
                    if self.dir_back.len() > 100 {
                        self.dir_back.remove(0);
                    }
                }
                self.dir_forward.clear();
            }
            if self.config.animations && crate::look::get().sweep && !self.cwd.is_empty() {
                self.sweep_at = Some(Instant::now());
            }
            self.prev_cwd = Some(std::mem::take(&mut self.cwd));
        }
        self.git_branch = get_git_branch(&new_cwd);
        *self.git_info.lock().unwrap_or_else(|e| e.into_inner()) = GitInfo::default();
        self.cwd = new_cwd;
        self.refresh_git_state();
        self.check_project();
    }

    /// The `.brash` of the directory: loaded if it is trusted, asked about if not.
    pub(crate) fn check_project(&mut self) {
        let found = if self.config.project_file { crate::project::find(&self.cwd) } else { None };
        let text = found.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
        let now = found.zip(text).map(|(p, t)| (p, crate::project::hash(&t), t));
        if now.as_ref().map(|(p, h, _)| (p.clone(), h.clone())) == self.project_in_use {
            return;
        }
        // what the last one brought goes away
        for name in std::mem::take(&mut self.project_aliases) {
            if let Some(shell) = self.session.as_mut() {
                shell.before_next(format!("unalias {name} 2>/dev/null"));
            }
        }
        crate::aliases::set_project(Vec::new());
        crate::segments::set_project(&[]);
        self.project_in_use = now.as_ref().map(|(p, h, _)| (p.clone(), h.clone()));
        let Some((path, hash, text)) = now else { return };
        if !crate::project::is_trusted(&path, &hash) {
            self.show_toast("a .brash is here and not trusted yet: brash-trust shows it, brash-trust yes loads it");
            return;
        }
        let project = crate::project::parse(&text);
        for (name, command) in &project.aliases {
            if let Some(shell) = self.session.as_mut() {
                shell.before_next(crate::aliases::line(name, command));
            }
        }
        self.project_aliases = project.aliases.iter().map(|(n, _)| n.clone()).collect();
        self.show_toast(format!(".brash loaded: {} aliases, {} segments", project.aliases.len(), project.segments.len()));
        crate::aliases::set_project(project.aliases);
        crate::segments::set_project(&project.segments);
    }

    /// The position (see `blocks`) of the next line of output.
    fn next_line(&self) -> usize {
        self.blocks.base + self.history.len() + self.scrollback.len()
    }

    /// Put `command` on the line, to be edited or run again.
    pub fn take_command(&mut self, command: &str) {
        self.input_chars = command.chars().collect();
        self.input_cursor = self.input_chars.len();
        self.hist_idx = -1;
        self.completions.clear();
    }

    /// What block mode says next to the line.
    pub fn block_hint(&self) -> Option<String> {
        let i = self.blocks.selected?;
        Some(format!("block {}/{}", i + 1, self.blocks.len()))
    }

    /// Show what one of brash's own commands says, as the output of a command.
    pub(crate) fn say(&mut self, command: &str, lines: Vec<String>, exit_code: i32) {
        let block = Block {
            cwd: self.cwd.clone(),
            git_branch: self.git_branch.clone(),
            git: self.git_info(),
            last: self.last,
            command: command.to_string(),
            lines,
            exit_code,
            duration_ms: 0,
            passthrough: false,
        };
        self.push_block(block);
    }

    fn push_block(&mut self, block: Block) {
        self.note_run(block.exit_code, block.duration_ms);
        self.last = Some(LastRun { code: block.exit_code, ms: block.duration_ms });
        // this command is already in the history: its number is the last one
        let n = self.cmd_history.len().saturating_sub(1);
        let (lines, header, tail) = block_lines(&block, &self.config.command_history, &self.config.command_result, n);
        let (start, len) = (self.next_line(), lines.len());
        self.blocks.begin(start, header, &block.command);
        self.blocks.finish(start + len - tail, start + len, block.exit_code == 0);
        self.blocks.took(block.duration_ms);
        self.scrollback.extend(lines);
    }

    /// The command noted when it was typed has ended.
    fn note_run(&mut self, code: i32, ms: u128) {
        let Some((command, cwd, branch)) = self.pending_run.take() else { return };
        let run = crate::recall::Run { at: crate::recall::now(), code, ms: ms as u64, branch: branch.unwrap_or_default(), cwd, command };
        if let Some(line) = run.line() {
            self.history_store().meta().append(&line);
        }
    }

    pub(crate) fn history_store(&self) -> crate::history::Store {
        crate::history::Store::new(self.config.history_file.as_deref(), self.config.history_size)
    }

    pub fn open_recall(&mut self) {
        let runs = self.history_store().meta().load().iter().filter_map(|l| crate::recall::Run::parse(l)).collect();
        let repo = std::path::Path::new(&self.cwd).ancestors().find(|d| d.join(".git").exists()).map(|d| d.to_string_lossy().to_string());
        let saved = (self.input_chars.clone(), self.input_cursor);
        self.dismiss_completions();
        let mut panel = crate::recall::Panel::new(&self.cmd_history, runs, &self.cwd, repo, saved);
        if self.config.history_local {
            panel.begin_local();
        }
        self.recall = Some(panel);
    }

    /// Close the history panel, with `command` on the line, or what was there before.
    pub fn close_recall(&mut self, command: Option<String>) {
        let Some(panel) = self.recall.take() else { return };
        match command {
            Some(command) => self.take_command(&command),
            None => (self.input_chars, self.input_cursor) = panel.saved,
        }
    }

    /// Move to the completion after (or before) and put it on the line.
    pub(crate) fn step_completion(&mut self, back: bool) {
        let n = self.completions.len();
        if n == 0 {
            return;
        }
        self.completion_idx = match (self.completion_chosen, back) {
            // none yet: the first, or the last
            (false, false) => 0,
            (false, true) => n - 1,
            (true, _) => (self.completion_idx + if back { n - 1 } else { 1 }) % n,
        };
        self.insert_completion();
    }

    /// Is there on the line something proposed that you did not write?
    pub(crate) fn proposes(&self) -> bool {
        self.completion_chosen && self.input_chars.get(self.completion_base..self.input_cursor).is_some_and(|word| word != self.completion_common)
    }

    /// Where what is proposed begins (it ends at the cursor): after what all the matches share, if it
    /// goes on from there.
    pub(crate) fn proposal_start(&self) -> Option<usize> {
        let word = self.input_chars.get(self.completion_base..self.input_cursor).filter(|_| self.proposes())?;
        let yours = if word.starts_with(&self.completion_common) { self.completion_common.len() } else { 0 };
        Some(self.completion_base + yours)
    }

    /// Take the proposal off the line: what the matches share is left, and the list stays.
    pub(crate) fn withdraw_proposal(&mut self) {
        self.replace_word(self.completion_common.clone());
        (self.completion_chosen, self.completion_idx) = (false, 0);
    }

    /// `Backspace` with the list open: first the proposal goes, then what was filled in because all
    /// the matches share it. False when only your own text is left (to be rubbed out as usual).
    pub(crate) fn step_back(&mut self) -> bool {
        if self.proposes() {
            self.withdraw_proposal();
            return true;
        }
        let word = self.input_chars.get(self.completion_base..self.input_cursor);
        if self.completions.is_empty() || self.completion_common == self.completion_typed || word != Some(&self.completion_common[..]) {
            return false;
        }
        self.completion_common = self.completion_typed.clone();
        self.withdraw_proposal();
        true
    }

    /// Is the box with the list on screen? (Not for the only match once it is on the line.)
    pub fn list_shown(&self) -> bool {
        !self.completions.is_empty() && !(self.completion_chosen && self.completions.len() == 1)
    }

    /// The word of the list was written on or rubbed out: show what completes it now.
    pub(crate) fn refresh_completions(&mut self, base: usize) {
        let start = get_word_boundary(&self.input_chars, self.input_cursor);
        if start != base || self.input_cursor == 0 {
            return; // another word: that list is over
        }
        (self.completion_live, self.completion_base) = (true, base);
        let found = self.matches(start);
        let word: String = self.input_chars[start..self.input_cursor].iter().collect();
        // (offering what is already written is offering nothing)
        if found.is_empty() || found == [word.as_str()] {
            return;
        }
        self.completions = found;
        self.completion_typed = word.chars().collect();
        self.completion_common = self.completion_typed.clone();
    }

    /// What completes the word that begins at `start`, what you use first.
    fn matches(&mut self, start: usize) -> Vec<String> {
        let line: String = self.input_chars[..self.input_cursor].iter().collect();
        let word: String = self.input_chars[start..self.input_cursor].iter().collect();
        // more letters of the same word: no need to ask again
        let narrowed = self.completion_pool.as_ref().and_then(|(asked, pool)| {
            let more = line.strip_prefix(asked.as_str()).filter(|more| more.chars().all(char::is_alphanumeric))?;
            let begun = asked.chars().count() > start && !asked.ends_with(['/', '=']);
            let left: Vec<String> = pool.iter().filter(|c| c.starts_with(&word)).cloned().collect();
            (begun && !more.is_empty() && !left.is_empty()).then_some(left)
        });
        let mut found = match narrowed {
            Some(left) => left,
            None => {
                let c = &self.config;
                let (found, notes) = complete_for_tab(&self.input_chars, self.input_cursor, &self.cwd, c.completion_anywhere, c.completion_from);
                self.completion_notes = notes;
                self.completion_pool = Some((line, found.clone()));
                found
            }
        };
        let command = self.input_chars[..start].iter().all(|c| c.is_whitespace());
        crate::rank::order(&mut found, command, &self.cmd_history, &self.completion_runs, &self.cwd);
        // what the program is for goes ahead of what you used (the order by use stays inside each group)
        if !command {
            let before: String = self.input_chars[..start].iter().collect();
            crate::kinds::arrange(&mut found, before.rsplit('\n').next().unwrap_or(""), &self.cwd);
        }
        found
    }

    /// Put the chosen completion in place of the word.
    fn insert_completion(&mut self) {
        let Some(word) = self.completions.get(self.completion_idx) else { return };
        self.replace_word(word.chars().collect());
        self.completion_chosen = true;
    }

    /// Close the list, and put the word back as it was if one of the list took its place.
    pub(crate) fn cancel_completion(&mut self) {
        if self.completion_chosen || self.completion_common != self.completion_typed {
            let typed = std::mem::take(&mut self.completion_typed);
            self.replace_word(typed);
        }
        self.dismiss_completions();
    }

    /// The word being completed (from `completion_base` to the cursor) is now `word`.
    fn replace_word(&mut self, word: Vec<char>) {
        let (base, len) = (self.completion_base, word.len());
        self.input_chars.splice(base..self.input_cursor, word);
        self.input_cursor = base + len;
    }

    fn push_cmd(&mut self, cmd: &str) {
        self.cmd_history.push(cmd.to_string());
        let store = crate::history::Store::new(self.config.history_file.as_deref(), self.config.history_size);
        store.append(cmd);
        self.history_stamp = store.stamp();
    }

    /// What another window of brash ran is in `↑` and `Ctrl+R` here too: the file is looked at
    /// once a second, and read again only when it changed (not while you walk through the history).
    pub fn poll_history(&mut self) {
        if !self.config.history_live || self.history_looked.elapsed() < std::time::Duration::from_secs(1) {
            return;
        }
        self.history_looked = Instant::now();
        // an alias that another window kept (or took away) is known here, and by the shell that stays
        let stamp = crate::aliases::stamp();
        if stamp != self.aliases_stamp {
            self.aliases_stamp = stamp;
            let (changed, gone) = crate::aliases::reload();
            if let Some(shell) = self.session.as_mut() {
                let fish = crate::executor::shell().ends_with("fish");
                for name in &gone {
                    shell.before_next(format!("unalias {name} 2>/dev/null"));
                }
                if !fish {
                    for (name, command) in &changed {
                        shell.before_next(crate::aliases::line(name, command));
                    }
                }
            }
            if !changed.is_empty() {
                self.show_toast(format!("alias {} from another window", changed.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")));
            }
        }
        let store = crate::history::Store::new(self.config.history_file.as_deref(), self.config.history_size);
        let stamp = store.stamp();
        if self.history_stamp.is_none() {
            self.history_stamp = stamp;
        }
        if stamp == self.history_stamp || stamp.is_none() || self.hist_idx != -1 || self.recall.is_some() {
            return;
        }
        self.history_stamp = stamp;
        let loaded = store.load();
        if !loaded.is_empty() {
            self.cmd_history = loaded;
        }
    }

    pub fn on_pty_output(&mut self, data: Vec<u8>) {
        self.last_output = Instant::now();
        if self.relay.active {
            self.relay.scan(&data);
            self.relay.out.extend_from_slice(&data);
            for &b in &data {
                if b == b'\n' {
                    self.relay_tail.clear();
                    self.relay_hinted = false;
                } else {
                    self.relay_tail.push(b);
                }
            }
            if self.relay_tail.len() > 400 {
                self.relay_tail.drain(..self.relay_tail.len() - 400);
            }
            return;
        }
        // Did the program just switch to the alternate screen?
        // (with no command running, as with a job of the persistent shell, it is just text)
        let enter = ALT_ENTER.iter().filter_map(|n| find(&data, n)).min().filter(|_| self.is_running());
        let (before, after) = match enter {
            Some(i) => data.split_at(i),
            None => (&data[..], &data[..0]),
        };
        // only a line that is written over, or not ended yet, says how far along it is: the `80%`
        // in the output of `df` is not progress
        let (mut said, mut ended) = (None, 0);
        for out in self.running_line_buffer.process(before) {
            match out {
                Output::Line(l) => {
                    let mut line = crate::look::syntax(crate::look::color_level(ansi_line(&l)), &mut self.in_diff);
                    // every other line of a command has a faint background (`zebra`)
                    if let Some(bg) = crate::look::get().zebra.filter(|_| self.stripe) {
                        line.style = line.style.bg(bg);
                    }
                    self.stripe = !self.stripe;
                    self.scrollback.push(line);
                    ended += 1;
                }
                Output::Rewrite { back, line } => {
                    let line = ansi_line(&line);
                    said = percent_of(&line).or(said);
                    self.rewrite_line(back, line);
                }
            }
        }
        let partial = self.running_line_buffer.partial();
        if !partial.is_empty() {
            said = percent_of(&ansi_line(partial)).or(said);
        }
        if self.config.progress {
            self.note_progress(said, ended);
        }
        if enter.is_some() {
            self.relay.active = true;
            self.relay.starting = true;
            self.relay.in_alt = false;
            self.relay.used_alt = false;
            self.relay.app_cursor = false;
            self.relay.scan(after);
            self.relay.out.extend_from_slice(after);
        }
    }

    fn note_progress(&mut self, said: Option<u8>, ended: usize) {
        if said.is_some() {
            (self.progress, self.progress_age) = (said, 0);
        } else if self.progress.is_some() {
            // some lines later without a word of it: that was over
            self.progress_age += ended;
            if self.progress_age > 3 {
                self.progress = None;
            }
        }
    }

    /// The line `back` lines from the end of the output is now `line`.
    fn rewrite_line(&mut self, back: usize, line: Line<'static>) {
        let waiting = self.scrollback.len();
        if back <= waiting {
            self.scrollback[waiting - back] = line;
        } else if let Some(i) = self.history.len().checked_sub(back - waiting) {
            self.history[i] = line;
            self.rewritten = self.rewritten.max(back - waiting);
        }
    }

    pub fn on_pty_exit(&mut self, exit_code: u32) {
        self.progress = None;
        (self.waiting, self.ask_keys) = (None, 0);
        let remaining = self.running_line_buffer.flush();
        self.scrollback.extend(remaining.iter().map(|l| ansi_line(l)));

        if std::mem::take(&mut self.quiet_run) {
            // the startup command: nothing after its output, and as if it never ran
            self.running_command.clear();
            self.git_branch = get_git_branch(&self.cwd);
            self.refresh_git_state();
            self.pty_handle = None;
            self.running_line_buffer.reset();
            if self.relay.active {
                self.relay.active = false;
                self.relay.finish = true;
            }
            return;
        }
        self.theme_after(&self.running_command.clone());
        let duration_ms = self.running_start.elapsed().as_millis();
        // a command that took a while: the lines of the bar light up for a moment, to see it ended
        if self.config.animations && crate::look::get().fade && duration_ms >= 10_000 {
            self.flash_until = Some(Instant::now() + std::time::Duration::from_millis(900));
        }
        if self.config.animations && exit_code != 0 && crate::look::get().glitch {
            self.glitch_at = Some(Instant::now());
            self.glitch_cmd = crate::multiline::one_line(&self.running_command);
        }
        let ended = LastRun { code: exit_code as i32, ms: duration_ms };
        let ctx = PromptCtx {
            cwd: &self.running_cwd,
            history_len: self.cmd_history.len().saturating_sub(1),
            git_branch: self.running_branch.as_deref(),
            git_state: self.running_git.state,
            git: self.running_git.clone(),
            command: Some(&self.running_command),
            last: Some(ended),
            in_result: true,
        };
        let mut line = result_lines(&self.config.command_result, &ctx);
        // what it printed, in a few words next to its result
        // (not if the history was cut during the run: the count would be wrong)
        if self.config.run_summary && self.running_body >= self.blocks.base {
            let skip = self.running_body.saturating_sub(self.blocks.base);
            let printed: Vec<String> = self.history.iter().chain(&self.scrollback).skip(skip).map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
            if let (Some(text), Some(last)) = (crate::summary::of(&printed).text(), line.last_mut()) {
                last.spans.push(ratatui::text::Span::styled(format!("  · {text}"), ratatui::style::Style::default().add_modifier(ratatui::style::Modifier::DIM)));
            }
        }
        // a long one says when it ended and how long it took, so that it is found when you come back to it
        let long = crate::look::get().long_run;
        let nested = crate::executor::nested_shell(&self.running_command);
        if nested.is_some() {
            let th = crate::theme::colors();
            let me = crate::lock::user().unwrap_or_default();
            let text = format!(" back as {me} · {} inside ", crate::progress::time(duration_ms as u64));
            let fill = usize::from(self.term_cols).min(72).saturating_sub(text.chars().count() + 3);
            line.push(ratatui::text::Line::from(vec![
                ratatui::text::Span::styled("───", ratatui::style::Style::default().fg(th.border)),
                ratatui::text::Span::styled(text, ratatui::style::Style::default().fg(th.accent)),
                ratatui::text::Span::styled("─".repeat(fill), ratatui::style::Style::default().fg(th.border)),
            ]));
        } else if long > 0 && duration_ms >= u128::from(long) * 1000 {
            let th = crate::theme::colors();
            let color = if ended.code == 0 { th.success } else { th.error };
            let text = format!(" ended {} · took {} ", crate::prompt::strftime("%H:%M"), crate::progress::time(duration_ms as u64));
            let fill = usize::from(self.term_cols).min(72).saturating_sub(text.chars().count() + 3);
            line.push(ratatui::text::Line::from(vec![
                ratatui::text::Span::styled("───", ratatui::style::Style::default().fg(th.border)),
                ratatui::text::Span::styled(text, ratatui::style::Style::default().fg(color)),
                ratatui::text::Span::styled("─".repeat(fill), ratatui::style::Style::default().fg(th.border)),
            ]));
        }
        self.suggest(ended.code, self.running_body);
        self.offer_recipe(ended.code);
        self.note_run(ended.code, ended.ms);
        self.tell_ended(ended.code, ended.ms);
        self.offer_alias(ended.code);
        let tail = self.next_line();
        self.blocks.finish(tail, tail + line.len(), exit_code == 0);
        self.blocks.took(ended.ms);
        self.usual = None;
        self.pin_is_stale(&self.running_command.clone());
        self.scrollback.extend(line);
        self.last = Some(ended);
        self.running_command.clear();
        self.git_branch = get_git_branch(&self.cwd);
        self.refresh_git_state();
        if self.relay.active {
            self.relay.active = false;
            self.relay.finish = true;
        }
        self.pty_handle = None;
        self.running_line_buffer.reset();
    }

    /// A full-screen program (`vim`, `less`...) that ran in `p` has ended.
    /// After `brash-themes` (another brash, which writes the theme in `brash.conf`): this one takes it at once.
    fn theme_after(&mut self, command: &str) {
        if command.trim() != "brash-themes" {
            return;
        }
        let (cfg, _) = crate::config::load_full();
        crate::theme::use_theme(cfg.theme.as_deref().unwrap_or("default"), &cfg.colors);
        (self.config.theme, self.config.colors) = (cfg.theme, cfg.colors);
    }

    pub fn on_passthrough_done(&mut self, p: PendingPassthrough, exit_code: i32, duration_ms: u128) {
        self.theme_after(&p.command);
        self.git_branch = get_git_branch(&self.cwd);
        self.refresh_git_state();
        let block = Block {
            cwd: p.cwd,
            git_branch: p.git_branch,
            git: p.git,
            last: p.last,
            command: p.command,
            lines: Vec::new(),
            exit_code,
            duration_ms,
            passthrough: true,
        };
        self.push_block(block);
    }

    /// A key while a command runs that is for the line of the next one (`Alt+Q`). False: it is
    /// for the program.
    pub(crate) fn queue_key(&mut self, key: crossterm::event::KeyEvent) -> bool {
        use crossterm::event::{KeyCode, KeyModifiers};
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let Some(next) = self.typing_next.as_mut() else {
            let asked = alt && !ctrl && key.code == KeyCode::Char('q');
            if asked {
                self.typing_next = Some(String::new());
            }
            return asked;
        };
        match key.code {
            KeyCode::Enter => {
                let command = std::mem::take(next);
                self.typing_next = None;
                if !command.trim().is_empty() {
                    self.queue.push(command);
                }
            }
            KeyCode::Esc => self.typing_next = None,
            KeyCode::Char('c' | 'g') if ctrl => self.typing_next = None,
            KeyCode::Char('u') if ctrl => next.clear(),
            KeyCode::Backspace => {
                next.pop();
            }
            KeyCode::Char(c) if !ctrl && !alt => next.push(c),
            _ => {}
        }
        true
    }

    /// The command ended: run the next one if it worked, else leave them on the line. Call once
    /// per turn of the main loop.
    pub fn tick_queue(&mut self) {
        if self.is_running() || self.pending_passthrough.is_some() || self.quit.is_some() {
            return;
        }
        if !self.queue.is_empty() {
            if self.last.is_some_and(|l| l.code != 0) {
                let all = std::mem::take(&mut self.queue).join(" && ");
                self.take_command(&all);
                self.show_toast("it failed: what was waiting is on the line");
            } else {
                let next = self.queue.remove(0);
                self.run_command(next);
                return;
            }
        }
        // it ended while the next one was being written: that goes on, on the line
        if let Some(next) = self.typing_next.take() {
            if self.input_chars.is_empty() {
                self.take_command(&next);
            }
        }
    }

    pub(crate) fn forward_key_to_pty(&mut self, key: crossterm::event::KeyEvent) {
        use crossterm::event::{KeyCode, KeyModifiers};
        // an answer that is not shown is drawn as dots
        if self.waiting.as_ref().is_some_and(|a| a.kind == crate::ask::Kind::Secret) {
            match key.code {
                KeyCode::Char(_) if !key.modifiers.contains(KeyModifiers::CONTROL) => self.ask_keys += 1,
                KeyCode::Backspace => self.ask_keys = self.ask_keys.saturating_sub(1),
                KeyCode::Enter => self.ask_keys = 0,
                _ => {}
            }
        }

        let app_cur = self.relay.active && self.relay.app_cursor;
        let raw: Option<Vec<u8>> = match key.code {
            KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let lo = c.to_ascii_lowercase();
                if lo.is_ascii_lowercase() {
                    Some(vec![lo as u8 - b'a' + 1])
                } else {
                    None
                }
            }
            KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::ALT) => {
                let mut buf = [0u8; 4];
                let s = c.encode_utf8(&mut buf);
                let mut v = vec![b'\x1b'];
                v.extend_from_slice(s.as_bytes());
                Some(v)
            }
            KeyCode::Char(c) => {
                let mut buf = [0u8; 4];
                Some(c.encode_utf8(&mut buf).as_bytes().to_vec())
            }
            KeyCode::Enter => Some(b"\r".to_vec()),
            KeyCode::Backspace => Some(b"\x7f".to_vec()),
            KeyCode::Delete => Some(b"\x1b[3~".to_vec()),
            KeyCode::Tab => Some(b"\t".to_vec()),
            KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
            KeyCode::Esc => Some(b"\x1b".to_vec()),
            // application cursor mode (\x1b[?1h) wants SS3 sequences
            KeyCode::Up => Some(if app_cur { b"\x1bOA".to_vec() } else { b"\x1b[A".to_vec() }),
            KeyCode::Down => Some(if app_cur { b"\x1bOB".to_vec() } else { b"\x1b[B".to_vec() }),
            KeyCode::Right => Some(if app_cur { b"\x1bOC".to_vec() } else { b"\x1b[C".to_vec() }),
            KeyCode::Left => Some(if app_cur { b"\x1bOD".to_vec() } else { b"\x1b[D".to_vec() }),
            KeyCode::Home => Some(if app_cur { b"\x1bOH".to_vec() } else { b"\x1b[H".to_vec() }),
            KeyCode::End => Some(if app_cur { b"\x1bOF".to_vec() } else { b"\x1b[F".to_vec() }),
            KeyCode::PageUp => Some(b"\x1b[5~".to_vec()),
            KeyCode::PageDown => Some(b"\x1b[6~".to_vec()),
            KeyCode::F(n) => match n {
                1 => Some(b"\x1bOP".to_vec()),
                2 => Some(b"\x1bOQ".to_vec()),
                3 => Some(b"\x1bOR".to_vec()),
                4 => Some(b"\x1bOS".to_vec()),
                5 => Some(b"\x1b[15~".to_vec()),
                6 => Some(b"\x1b[17~".to_vec()),
                7 => Some(b"\x1b[18~".to_vec()),
                8 => Some(b"\x1b[19~".to_vec()),
                9 => Some(b"\x1b[20~".to_vec()),
                10 => Some(b"\x1b[21~".to_vec()),
                11 => Some(b"\x1b[23~".to_vec()),
                12 => Some(b"\x1b[24~".to_vec()),
                _ => None,
            },
            _ => None,
        };

        if let (Some(data), Some(h)) = (raw, self.pty_handle.as_mut()) {
            h.write_input(&data);
        }
    }

    /// `↑` and `↓` through the commands run. `by_prefix`: only those that begin like what was written.
    /// The order `↑` goes through the history, as distances from the newest: what was run in this repository or
    /// directory first (newest first), then the rest.
    fn history_order(&self) -> Vec<i64> {
        let len = self.cmd_history.len() as i64;
        let all = 0..len;
        if !self.config.history_local {
            return all.collect();
        }
        let repo = std::path::Path::new(&self.cwd).ancestors().find(|d| d.join(".git").exists()).map(|d| d.to_string_lossy().to_string());
        let root = repo.unwrap_or_else(|| self.cwd.clone());
        let local: std::collections::HashSet<String> = self
            .history_store()
            .meta()
            .load()
            .iter()
            .filter_map(|l| crate::recall::Run::parse(l))
            .filter(|r| std::path::Path::new(&r.cwd).starts_with(&root))
            .map(|r| r.command)
            .collect();
        if local.is_empty() {
            return all.collect();
        }
        let is_local = |i: &i64| local.contains(&self.cmd_history[(len - 1 - i) as usize]);
        all.clone().filter(is_local).chain(all.filter(|i| !is_local(i))).collect()
    }

    pub(crate) fn nav_history(&mut self, up: bool, by_prefix: bool) {
        let len = self.cmd_history.len() as i64;
        let entry = |app: &App, i: i64| app.cmd_history[(len - 1 - i) as usize].clone();
        if self.cmd_history.is_empty() {
            return;
        }
        if up && self.hist_idx == -1 {
            self.saved_input = self.input_chars.clone();
            let upto = self.input_cursor.min(self.input_chars.len());
            self.hist_prefix = self.input_chars[..upto].iter().collect();
        }
        if self.hist_order.len() as i64 != len || self.hist_idx == -1 && up {
            self.hist_order = self.history_order();
        }
        let here: String = self.input_chars.iter().collect();
        let prefix = if by_prefix { self.hist_prefix.clone() } else { String::new() };
        // (with a prefix, what is already on the line is not offered again)
        let wanted = |app: &App, i: i64| {
            let e = entry(app, i);
            e.starts_with(&prefix) && (prefix.is_empty() || e != here)
        };
        let pos = self.hist_order.iter().position(|&i| i == self.hist_idx).map_or(-1, |p| p as i64);
        if up {
            let next = self.hist_order.iter().skip((pos + 1) as usize).copied().find(|&i| wanted(self, i));
            let Some(next) = next else { return };
            self.hist_idx = next;
            self.input_chars = entry(self, next).chars().collect();
            self.input_cursor = self.input_chars.len();
        } else {
            if self.hist_idx == -1 {
                return;
            }
            let next = self.hist_order.iter().take(pos.max(0) as usize).rev().copied().find(|&i| wanted(self, i));
            match next {
                Some(i) => {
                    self.hist_idx = i;
                    self.input_chars = entry(self, i).chars().collect();
                }
                None => {
                    self.hist_idx = -1;
                    self.input_chars = self.saved_input.clone();
                }
            }
            self.input_cursor = self.input_chars.len();
        }
    }

    pub(crate) fn dismiss_completions(&mut self) {
        self.completions.clear();
        self.completion_idx = 0;
        self.completion_chosen = false;
        self.completion_live = false;
    }

    pub(crate) fn handle_tab(&mut self, shift: bool) {
        // on an empty line, Tab takes the suggestion (without running it), like the right arrow does;
        // with something written it completes as usual
        if !shift && self.input_chars.is_empty() && self.completions.is_empty() && self.accept_preview() {
            return;
        }
        // the only match is on the line: this Tab takes it and goes on from there (into a directory)
        if self.completion_chosen && self.completions.len() == 1 {
            self.dismiss_completions();
        }
        if !self.completions.is_empty() {
            self.step_completion(shift);
            return;
        }
        if !shift && self.open_chooser() {
            return;
        }
        let word_start = get_word_boundary(&self.input_chars, self.input_cursor);
        self.completion_pool = None;
        self.completion_runs = self.history_store().meta().load().iter().filter_map(|l| crate::recall::Run::parse(l)).collect();
        let found = self.matches(word_start);
        let before: String = self.input_chars[..word_start].iter().collect();
        let found = crate::completion::bare_if_nothing_inside(found, &before, &self.cwd);
        let word: String = self.input_chars[word_start..self.input_cursor].iter().collect();
        if found.is_empty() || found == [word.as_str()] {
            return;
        }
        // what they all begin with is filled in for good (if it goes on from what is written, and
        // does not end in the middle of an escape)
        let mut common = common_prefix(&found);
        if common.chars().rev().take_while(|&c| c == '\\').count() % 2 == 1 {
            common.pop();
        }
        // (with a single match all of it is a proposal)
        let filled = found.len() > 1 && common.starts_with(&word);
        self.completion_common = if filled { common.chars().collect() } else { word.chars().collect() };
        self.completions = found;
        self.completion_base = word_start;
        self.completion_idx = 0;
        self.completion_live = true;
        self.completion_typed = word.chars().collect();
        // the first one is proposed on the line straight away
        self.insert_completion();
    }

    /// `Tab` where a branch, a process or a container goes: a list to find it in. False: it is
    /// not such a place, or nothing there has what is written.
    fn open_chooser(&mut self) -> bool {
        let cursor = self.input_cursor.min(self.input_chars.len());
        let start = get_word_boundary(&self.input_chars, cursor);
        let word: String = self.input_chars[start..cursor].iter().collect();
        let mid_word = self.input_chars.get(cursor).is_some_and(|c| !c.is_whitespace());
        if !self.config.choosers || mid_word || word.starts_with(['-', '%', '$']) {
            return false;
        }
        let before: String = self.input_chars[..start].iter().collect();
        let Some(kind) = crate::chooser::kind(&before) else { return false };
        let program = crate::explain::words(&before).first().copied().unwrap_or("");
        if self.config.choosers_skip.iter().any(|p| p == program) {
            return false;
        }
        let list = crate::chooser::list(&kind, &self.cwd);
        let palette = crate::palette::Palette::chooser(&list, &word);
        if palette.shown.is_empty() {
            return false;
        }
        let palette = if self.config.chooser_preview { palette.with_preview(kind.clone()) } else { palette };
        self.chooser_saved = Some((self.input_chars.clone(), self.input_cursor));
        self.input_chars.drain(start..cursor);
        self.input_cursor = start;
        self.palette = Some(palette);
        true
    }

    /// Run `[system] cmd`: like a typed command, but only its output is shown (no line before
    /// or after it), and it is not remembered (history, `\?`, `\R`).
    pub fn run_startup_command(&mut self, cmd: String) {
        let mut cmd = cmd.trim().to_string();
        match handle_builtin(&crate::executor::expand_builtin_alias(&cmd), &self.cwd, self.prev_cwd.as_deref(), &mut self.dir_stack) {
            BuiltinResult::Cwd { new_cwd, error, then, .. } => {
                let ok = error.is_none();
                match error {
                    Some(e) => self.scrollback.push(ansi_line(&e)),
                    None => self.set_cwd(new_cwd),
                }
                // `cd dir && command`: the command goes on from there
                match then {
                    Some(t) if ok || !t.only_if_ok => cmd = t.rest,
                    _ => return,
                }
            }
            BuiltinResult::Env { error, output } => {
                self.scrollback.extend(output.iter().chain(error.iter()).map(|l| ansi_line(l)));
                // the shell that stays started without it: another one, with it
                if self.session.take().is_some() {
                    self.start_session();
                }
                return;
            }
            BuiltinResult::Clear | BuiltinResult::Nothing | BuiltinResult::Exit(_) | BuiltinResult::Update | BuiltinResult::Themes => return, // not for a startup command
            BuiltinResult::None => {}
        }
        match spawn_command(&cmd, &self.cwd, self.term_cols, self.term_rows, self.event_tx.clone()) {
            Ok(handle) => {
                self.pty_handle = Some(handle);
                self.running_command = cmd;
                self.running_cwd = self.cwd.clone();
                self.running_branch = self.git_branch.clone();
                self.running_git = self.git_info();
                self.running_line_buffer.reset();
                self.running_start = Instant::now();
                self.quiet_run = true;
            }
            Err(e) => self.scrollback.push(ansi_line(&format!("brash: cmd failed: {}", e))),
        }
    }

    pub(crate) fn run_command(&mut self, cmd: String) {
        let trimmed = cmd.trim().to_string();
        if trimmed.is_empty() { return; }
        self.explain = None;
        if self.suggestion.take().is_some() {
            self.toasts.clear();
        }
        // running something else is the end of watching
        if self.watch.as_ref().is_some_and(|w| w.command != trimmed) {
            self.watch = None;
        }
        if !matches!(trimmed.split_whitespace().next(), Some("exit" | "quit")) {
            self.jobs_warned = false;
        }

        // a command typed with a space before it (a secret), or the same as the last, is not kept
        // what the history panel will know of this run (nothing of a command kept secret)
        self.progress = None;
        self.pending_run = (!cmd.starts_with([' ', '\t'])).then(|| (trimmed.clone(), self.cwd.clone(), self.git_branch.clone()));

        if should_record(&cmd, self.cmd_history.last().map(String::as_str)) {
            self.push_cmd(&trimmed);
        }

        let old_cwd = self.cwd.clone();
        let old_branch = self.git_branch.clone();
        let old_git = self.git_info();
        let prev_last = self.last;

        if !trimmed.contains('\n') && self.own_command(&trimmed) {
            // (brash's own commands have no end to wait for: they are in the history panel from now)
            self.note_run(0, 0);
            return;
        }

        // `| command` works on what was printed before
        let piped = match self.pipe_command(&trimmed) {
            Some(Ok(exec)) => Some(exec),
            Some(Err(error)) => {
                self.say(&trimmed, vec![error], 1);
                return;
            }
            None => None,
        };

        // `z words` is a `cd` to a directory you use
        let several = trimmed.contains('\n');
        let line = match self.jump(&trimmed).filter(|_| !several) {
            Some(Ok(line)) => line,
            Some(Err(error)) => {
                self.push_block(Block {
                    cwd: old_cwd,
                    git_branch: old_branch,
                    git: old_git,
                    last: prev_last,
                    command: trimmed,
                    lines: vec![error],
                    exit_code: 1,
                    duration_ms: 0,
                    passthrough: false,
                });
                return;
            }
            None => piped.unwrap_or_else(|| trimmed.clone()),
        };

        // what the shell is to run: the line, or what follows `cd dir &&`
        let mut exec = line.clone();
        // an error of a `cd` that did not stop the line (`cd nowhere; ls`), shown before its output
        let mut cd_error: Option<String> = None;
        let mut force_passthrough = false;
        // the shell that stays does `cd`, `export` and the like itself: brash follows it
        let first = line.split_whitespace().next().unwrap_or("");
        let ours = !self.wants_session() || matches!(first, "clear" | "brash" | "exit" | "quit" | "brash-update" | "brash-upgrade" | "brash-version" | "brash-themes");
        // (of several lines, all of it is the shell's)
        let builtin = if ours && !several {
            handle_builtin(&crate::executor::expand_builtin_alias(&line), &old_cwd, self.prev_cwd.as_deref(), &mut self.dir_stack)
        } else {
            BuiltinResult::None
        };
        match builtin {
            BuiltinResult::Clear => {
                self.pending_clear = true;
                return;
            }
            BuiltinResult::Nothing => {
                self.show_toast("already in brash");
                return;
            }
            BuiltinResult::Update => {
                // it asks questions: it runs as `brash --update`, with the real terminal
                exec = format!("{} --update", crate::executor::shell_quote(&own_path()));
                force_passthrough = true;
            }
            BuiltinResult::Themes => {
                // this brash, not whichever is first in `PATH`
                exec = format!("{} --themes", crate::executor::shell_quote(&own_path()));
                force_passthrough = true;
            }
            BuiltinResult::Exit(code) => {
                // leave through the main loop, which restores the terminal first
                self.leave(code);
                return;
            }
            BuiltinResult::Cwd { new_cwd, error, then, output } => {
                let failed = error.is_some();
                match then {
                    // `cd dir && command` / `cd dir; command`: the shell runs the rest from there
                    Some(t) if !(failed && t.only_if_ok) => {
                        if failed {
                            cd_error = error;
                        } else {
                            self.set_cwd(new_cwd);
                        }
                        exec = t.rest;
                    }
                    _ => {
                        let lines = error.map(|e| vec![e]).unwrap_or(output);
                        if !failed {
                            self.set_cwd(new_cwd);
                        }
                        self.push_block(Block {
                            cwd: old_cwd,
                            git_branch: old_branch,
                            git: old_git.clone(),
                            last: prev_last,
                            command: trimmed,
                            lines,
                            exit_code: if failed { 1 } else { 0 },
                            duration_ms: 0,
                            passthrough: false,
                        });
                        return;
                    }
                }
            }
            BuiltinResult::Env { error, output } => {
                let exit_code = if error.is_some() { 1 } else { 0 };
                let mut lines = output;
                lines.extend(error);
                self.push_block(Block {
                    cwd: old_cwd,
                    git_branch: old_branch,
                    git: old_git.clone(),
                    last: prev_last,
                    command: trimmed,
                    lines,
                    exit_code,
                    duration_ms: 0,
                    passthrough: false,
                });
                return;
            }
            BuiltinResult::None => {}
        }

        let full_terminal = force_passthrough || needs_passthrough(&exec);
        if self.wants_session() && self.run_in_session(&trimmed, &exec, full_terminal, old_git.clone(), prev_last) {
            return;
        }

        if full_terminal {
            self.pending_passthrough = Some(PendingPassthrough {
                command: trimmed,
                exec,
                cwd: old_cwd,
                run_cwd: self.cwd.clone(),
                git_branch: old_branch,
                git: old_git.clone(),
                last: prev_last,
            });
            return;
        }

        // PTY command
        let tx = self.event_tx.clone();
        match spawn_command(&exec, &self.cwd, self.term_cols, self.term_rows, tx) {
            Ok(handle) => {
                self.begin_run(handle, trimmed, prev_last, old_git);
                if let Some(e) = cd_error {
                    self.scrollback.push(ansi_line(&e));
                }
            }
            Err(e) => {
                self.push_block(Block {
                    cwd: old_cwd,
                    git_branch: old_branch,
                    git: old_git.clone(),
                    last: prev_last,
                    command: trimmed,
                    lines: vec![format!("brash: spawn failed: {}", e)],
                    exit_code: 1,
                    duration_ms: 0,
                    passthrough: false,
                });
            }
        }
    }

    /// What to run for `z words` (see `jump`). `None`: it is not that, or you have a `z`.
    fn jump(&self, line: &str) -> Option<Result<String, String>> {
        let rest = line.strip_prefix('z').filter(|r| r.is_empty() || r.starts_with(' '))?;
        // anything else on the line is the shell's business
        if rest.contains([';', '|', '&', '<', '>', '$', '`', '"', '\'', '\\']) {
            return None;
        }
        let own = crate::executor::is_alias("z") || crate::session::has_name("z") || crate::completion::on_path("z");
        if own {
            return None;
        }
        let words: Vec<&str> = rest.split_whitespace().collect();
        // nothing, `-`, `..` or a directory that is there: a plain `cd`
        let plain = match words[..] {
            [] => true,
            [w] => w == "-" || w.starts_with('~') || std::path::Path::new(&self.cwd).join(w).is_dir(),
            _ => false,
        };
        if plain {
            return Some(Ok(format!("cd{rest}")));
        }
        let runs: Vec<_> = self.history_store().meta().load().iter().filter_map(|l| crate::recall::Run::parse(l)).collect();
        Some(match crate::jump::best(&words, &runs, &self.cwd) {
            Some(dir) => Ok(format!("cd {}", crate::executor::shell_quote(&dir))),
            None => Err(format!("z: no directory like \"{}\" among those you have used", words.join(" "))),
        })
    }

    /// A command starts in `handle`: its line is printed and the bar shows it running.
    fn begin_run(&mut self, handle: PtyHandle, command: String, prev_last: Option<LastRun>, old_git: GitInfo) {
        self.pty_handle = Some(handle);
        self.running_command = command;
        self.running_cwd = self.cwd.clone();
        self.running_branch = self.git_branch.clone();
        self.running_git = old_git.clone();
        self.running_line_buffer.reset();
        let ctx = PromptCtx {
            cwd: &self.cwd,
            history_len: self.cmd_history.len().saturating_sub(1),
            git_branch: self.git_branch.as_deref(),
            git_state: old_git.state,
            git: old_git.clone(),
            last: prev_last,
            command: Some(&self.running_command),
            in_result: false,
        };
        let head = header_lines(&self.config.command_history, &ctx);
        let at = self.next_line();
        self.blocks.begin(at, head.len(), &self.running_command);
        self.scrollback.extend(head);
        self.running_body = self.next_line();
        self.held_lines = 0;
        self.stripe = false;
        self.in_diff = false;
        self.running_start = Instant::now();
        self.usual = if self.config.progress {
            let runs: Vec<_> = self.history_store().meta().load().iter().filter_map(|l| crate::recall::Run::parse(l)).collect();
            crate::recall::usual(&runs, &self.running_command, &self.cwd)
        } else {
            None
        };
    }

    // ── the shell that stays (`persistent_shell`) ───────────────────────────

    fn wants_session(&self) -> bool {
        self.config.persistent_shell && !self.session_failed && crate::session::Kind::of(&crate::executor::shell()).is_some()
    }

    fn note(&mut self, text: &str) {
        let warn = ratatui::style::Style::default().fg(crate::theme::colors().warn);
        self.scrollback.push(Line::from(ratatui::text::Span::styled(text.to_string(), warn)));
    }

    /// Leave brash. With jobs in the shell, only the second time in a row.
    pub fn leave(&mut self, code: i32) {
        if crate::session::jobs() > 0 && !std::mem::replace(&mut self.jobs_warned, true) {
            self.note("brash: there are jobs (`jobs` lists them); leave again to end them");
            return;
        }
        self.quit = Some(code);
    }

    /// Start the shell, if it is wanted and not there.
    pub fn start_session(&mut self) {
        if !self.wants_session() || self.session.is_some() {
            return;
        }
        let Some(kind) = crate::session::Kind::of(&crate::executor::shell()) else { return };
        let started = crate::session::Shell::new(kind).map_err(|e| e.to_string()).and_then(|mut shell| {
            let handle = crate::executor::spawn_shell(&shell.arguments(), &shell.variables(), &self.cwd, self.term_cols, self.term_rows, self.event_tx.clone()).map_err(|e| e.to_string())?;
            shell.idle = Some(handle);
            Ok(shell)
        });
        match started {
            Ok(shell) => self.session = Some(shell),
            Err(e) => {
                self.session_failed = true;
                self.note(&format!("brash: the persistent shell cannot start ({e}): commands run one by one"));
            }
        }
    }

    /// Leave (its files are removed, and its jobs get the hang up of the closed terminal).
    pub fn end_session(&mut self) {
        self.session = None;
        if let Some(file) = self.pipe_file.take() {
            let _ = std::fs::remove_file(file);
        }
    }

    /// False if the shell could not take the command (it is then run on its own).
    fn run_in_session(&mut self, command: &str, exec: &str, full_terminal: bool, old_git: GitInfo, prev_last: Option<LastRun>) -> bool {
        self.start_session();
        let cwd = self.cwd.clone();
        let Some(shell) = self.session.as_mut() else { return false };
        let Ok(line) = shell.command(exec, &cwd, full_terminal) else { return false };
        let Some(mut handle) = shell.idle.take() else { return false };
        handle.resize(self.term_cols, self.term_rows);
        // a shell that is still reading its startup files is not typed to: it gets the command when it says it is ready
        match self.session.as_mut().filter(|s| !s.ready) {
            Some(shell) => shell.queued = Some(line),
            None => handle.write_input(&line),
        }
        self.begin_run(handle, command.to_string(), prev_last, old_git);
        if full_terminal {
            // the program has the screen from the start, as if it had asked for it
            self.relay.active = true;
            self.relay.starting = true;
            self.relay.in_alt = false;
            self.relay.used_alt = false;
            self.relay.app_cursor = false;
            if let Some(user) = crate::executor::nested_shell(command) {
                self.relay.header = self.nested_rule(&format!(" {user}@{} · exit to return ", crate::prompt::hostname()), &user).into_bytes();
            }
        }
        true
    }

    /// A line that says something about a shell of another user: `───  text ───` in the color of the theme (the one of the
    /// error for root), as the bytes to write to the terminal.
    fn nested_rule(&self, text: &str, user: &str) -> String {
        let th = crate::theme::colors();
        let ansi = |c: ratatui::style::Color| match crate::look::rgb_of(c) {
            Some(ratatui::style::Color::Rgb(r, g, b)) => format!("\x1b[38;2;{r};{g};{b}m"),
            _ => String::new(),
        };
        let tone = if user == "root" { th.error } else { th.accent };
        let fill = usize::from(self.term_cols).min(72).saturating_sub(text.chars().count() + 3);
        format!("{}───\x1b[1m{}{text}\x1b[0m{}{}\x1b[0m\r\n", ansi(th.border), ansi(tone), ansi(th.border), "─".repeat(fill))
    }

    pub fn on_shell_output(&mut self, data: Vec<u8>) {
        let Some(shell) = self.session.as_mut() else { return };
        let (before, done) = shell.scan(&data);
        // (what the startup files print is not shown)
        if shell.ready && !before.is_empty() {
            self.on_pty_output(before);
        }
        if let Some((done, after)) = done {
            self.shell_done(done);
            if !after.is_empty() {
                self.on_shell_output(after);
            }
        }
    }

    /// The shell waits again: a command ended (or it has just started).
    fn shell_done(&mut self, done: crate::session::Done) {
        let Some(shell) = self.session.as_mut() else { return };
        let changes = shell.environment();
        shell.read_names();
        let started = std::mem::replace(&mut shell.ready, true);
        let path_changed = changes.iter().any(|(name, _)| name == "PATH");
        for (name, value) in changes {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        if path_changed {
            warm_command_cache();
        }
        crate::session::set_jobs(done.jobs);
        if !started {
            // the first mark: the startup files are done, and a command that was waiting is typed now
            let queued = self.session.as_mut().and_then(|s| s.queued.take());
            if let (Some(line), Some(handle)) = (queued, self.pty_handle.as_mut()) {
                handle.write_input(&line);
            }
            return;
        }
        if !self.is_running() {
            return;
        }
        if done.cwd != self.cwd && std::path::Path::new(&done.cwd).is_dir() {
            self.set_cwd(done.cwd);
        }
        let handle = self.pty_handle.take();
        if let Some(shell) = self.session.as_mut() {
            shell.idle = handle;
        }
        // 128 + SIGTSTP: a full-screen program says nothing about it on the screen we keep
        if self.relay.active && done.code == 128 + libc::SIGTSTP as u32 {
            self.note("brash: stopped; `fg` brings it back");
        }
        self.on_pty_exit(done.code);
    }

    pub fn on_shell_exit(&mut self, exit_code: u32) {
        let Some(shell) = self.session.take() else { return };
        crate::session::set_jobs(0);
        if shell.ready {
            self.note("brash: the shell ended; the next command starts another");
        } else {
            self.session_failed = true;
            self.note("brash: the persistent shell could not start: commands run one by one");
        }
        if self.is_running() {
            self.on_pty_exit(exit_code);
        }
    }
}

