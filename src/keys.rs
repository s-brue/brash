//! Readline-style line editing for the input bar (bash key bindings).
//!
//! Movement : Ctrl+A/E  Ctrl+B/F  Ctrl+←/→ Alt+B/F Alt+←/→  Home/End
//! Killing  : Ctrl+K Ctrl+U Ctrl+W Alt+D Alt+Backspace Ctrl+Backspace/Delete
//! Yanking  : Ctrl+Y  Alt+Y (rotate)  Alt+. (last argument)
//! Editing  : Ctrl+T Alt+T (transpose)  Alt+U/L/C (case)  Ctrl+D  Ctrl+H  Ctrl+_ (undo)
//! History  : Up/Down Ctrl+P/N  Alt+< Alt+>  Ctrl+R (panel, see `recall`) / Ctrl+S (incremental search)
//! Output   : Alt+/ (search it, see `find`)  Alt+O (take from it)  Alt+E (the next `file:line`)  Alt+H (what the options do)  Alt+Q (queue, while running)

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::App;

pub struct Search {
    pub query: String,
    /// Index into `cmd_history` of the current match.
    pub found: Option<usize>,
    pub failed: bool,
    pub forward: bool,
    pub saved: Vec<char>,
    pub saved_cursor: usize,
}

#[derive(Default)]
pub struct EditState {
    pub kill_ring: Vec<Vec<char>>,
    did_kill: bool,
    prev_kill: bool,
    yank_span: Option<(usize, usize)>,
    prev_yank: Option<(usize, usize)>,
    yank_pos: usize,
    lastarg: Option<(usize, (usize, usize))>,
    prev_lastarg: Option<(usize, (usize, usize))>,
    undo: Vec<(Vec<char>, usize)>,
    last_insert: bool,
    undoing: bool,
    undo_reset: bool,
    pub search: Option<Search>,
    /// `Ctrl+X` was pressed: the next key says what
    ctrl_x: bool,
}

const MAX_KILL_RING: usize = 60;
const MAX_UNDO: usize = 200;

// readline words are runs of alphanumerics
fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

fn word_back(ch: &[char], mut i: usize) -> usize {
    while i > 0 && !is_word(ch[i - 1]) { i -= 1; }
    while i > 0 && is_word(ch[i - 1]) { i -= 1; }
    i
}

fn word_fwd(ch: &[char], mut i: usize) -> usize {
    while i < ch.len() && !is_word(ch[i]) { i += 1; }
    while i < ch.len() && is_word(ch[i]) { i += 1; }
    i
}

// unix-word-rubout (Ctrl+W): whitespace-delimited
fn ws_back(ch: &[char], mut i: usize) -> usize {
    while i > 0 && ch[i - 1].is_whitespace() { i -= 1; }
    while i > 0 && !ch[i - 1].is_whitespace() { i -= 1; }
    i
}

/// What a paste puts on the line. Line breaks stay (a trailing one goes), tabs become spaces, and the other control characters (an escape sequence in a pasted web page...) are dropped.
pub fn paste_to_line(text: &str) -> Vec<char> {
    let text = text.trim_end_matches(['\n', '\r']);
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' => out.push('\n'),
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// What a paste sends to a running program: as typed (line breaks are Enter), without the
/// control characters that could be taken for keys or escape sequences.
pub fn paste_to_program(text: &str) -> Vec<u8> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\r');
            }
            '\t' => out.push('\t'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.into_bytes()
}

impl App {
    /// Text pasted with the terminal's bracketed paste: it goes on the line (or to the running
    /// program) and is **never run by itself**: you read it, then press Enter.
    pub fn handle_paste(&mut self, text: &str) {
        if self.is_running() {
            if let Some(next) = self.typing_next.as_mut() {
                next.push_str(&text.split_whitespace().collect::<Vec<_>>().join(" "));
            } else if let Some(h) = self.pty_handle.as_mut() {
                h.write_input(&paste_to_program(text));
            }
            return;
        }
        if let Some(panel) = self.recall.as_mut() {
            panel.query.push_str(&text.split_whitespace().collect::<Vec<_>>().join(" "));
            panel.search();
            return;
        }
        if self.ed.search.is_some() {
            self.accept_search();
        }
        self.dismiss_completions();
        let pasted = paste_to_line(text);
        if pasted.is_empty() {
            return;
        }
        let before = (self.input_chars.clone(), self.input_cursor);
        let at = self.input_cursor.min(self.input_chars.len());
        let len = pasted.len();
        self.input_chars.splice(at..at, pasted);
        self.input_cursor = at + len;
        self.hist_idx = -1;
        // one undo step for the whole paste
        self.ed.undo.push(before);
        if self.ed.undo.len() > MAX_UNDO {
            self.ed.undo.remove(0);
        }
        self.ed.last_insert = false;
        // dangerous things in it, or lines that will all run: said before `Enter`
        if self.config.paste_check {
            let dropped = text.trim_end_matches(['\n', '\r']).chars().filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')).count();
            let risky = !crate::paste::risks(text).is_empty();
            (self.paste_pending, self.paste_warned) = (risky, false);
            if let Some(said) = crate::paste::summary(text, dropped) {
                self.show_toast(said);
            }
        }
    }

    // Returns true if the app should exit.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        self.typed_at = std::time::Instant::now();
        if self.is_running() {
            // `Esc` ends brash-watch and brash-every even while a run is going: it is for them, not for
            // what runs (a full-screen program keeps every key)
            if self.watch.is_some() && key.code == KeyCode::Esc && key.modifiers.is_empty() && !self.relay.active && self.typing_next.is_none() {
                self.watch = None;
                self.show_toast("no longer watching");
                return false;
            }
            if !self.queue_key(key) {
                self.forward_key_to_pty(key);
            }
            return false;
        }
        if self.ed.search.is_some() {
            return self.handle_search_key(key);
        }
        if self.recall.is_none() {
            if let Some(action) = self.config.keymap.action(&key) {
                if self.run_key_action(action) {
                    return false;
                }
            }
        }
        if std::mem::take(&mut self.ed.ctrl_x) {
            if key.code == KeyCode::Char('e') && key.modifiers == KeyModifiers::CONTROL {
                self.dismiss_completions();
                self.edit = Some(crate::editor::Edit::Line);
            }
            return false;
        }
        if key.code == KeyCode::Char('x') && key.modifiers == KeyModifiers::CONTROL {
            self.ed.ctrl_x = true;
            return false;
        }
        if let KeyCode::Char(c @ ('e' | 'E')) = key.code {
            if key.modifiers.contains(KeyModifiers::ALT) && !key.modifiers.contains(KeyModifiers::CONTROL) {
                self.dismiss_completions();
                self.jump_to_place(c == 'E');
                return false;
            }
        }
        if key.code == KeyCode::Char('h') && key.modifiers == KeyModifiers::ALT {
            self.toggle_explain();
            return false;
        }
        if self.explain.is_some() && key.code == KeyCode::Esc && self.completions.is_empty() && self.recall.is_none() {
            self.explain = None;
            return false;
        }
        if key.code == KeyCode::Char('o') && key.modifiers == KeyModifiers::ALT {
            self.open_picker();
            return false;
        }
        if !self.is_running() && (key.code == KeyCode::F(1) || (key.code == KeyCode::Char('p') && key.modifiers == KeyModifiers::ALT)) {
            self.open_palette();
            return false;
        }
        if self.watch.is_some() && !self.is_running() && self.input_chars.is_empty() {
            let stop = key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL);
            if stop {
                self.watch = None;
                self.show_toast("no longer watching");
                return false;
            }
        }
        // `Tab` goes to the next hole of a recipe
        if key.code == KeyCode::Tab && !self.is_running() && self.recall.is_none() && self.ed.search.is_none() {
            let holes = crate::recipes::holes(&self.input_chars);
            if let Some(&(from, _)) = holes.iter().find(|h| h.0 > self.input_cursor).or(holes.first()) {
                self.input_cursor = from;
                return false;
            }
        }
        if self.recall.is_some() && self.handle_recall_key(key) {
            return false;
        }
        // with the list of completions open the arrows move in it, and Esc takes it back. Writing
        // and rubbing out change what it shows; any other key closes it and does what it always does
        // (Enter takes the one chosen; with none chosen it runs the line)
        if !self.completions.is_empty() && key.modifiers.is_empty() {
            match key.code {
                KeyCode::Up | KeyCode::Down if self.list_shown() => {
                    self.step_completion(key.code == KeyCode::Up);
                    return false;
                }
                KeyCode::Esc => {
                    self.cancel_completion();
                    return false;
                }
                // choosing from the list: Enter takes the one chosen, it does not run the line yet
                KeyCode::Enter if self.list_shown() && self.completion_chosen => {
                    self.dismiss_completions();
                    return false;
                }
                _ => {}
            }
        }

        // Shift+Tab: the next bar of the cycle; with completions to choose from, it goes back
        // through them
        let shift_tab = key.code == KeyCode::BackTab || (key.code == KeyCode::Tab && key.modifiers.contains(KeyModifiers::SHIFT));
        if shift_tab && self.config.shift_tab_mode && !self.list_shown() {
            self.config.next_bar();
            return false;
        }
        if key.code == KeyCode::BackTab {
            self.handle_tab(true);
            return false;
        }
        if key.code == KeyCode::Tab {
            self.handle_tab(key.modifiers.contains(KeyModifiers::SHIFT));
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let edits = match key.code {
            KeyCode::Backspace | KeyCode::Delete => true,
            KeyCode::Char('h' | 'w') if ctrl => true,
            KeyCode::Char(_) => !ctrl && !alt,
            _ => false,
        };
        // with a proposal on the line: Backspace takes it away whole (and then what was filled in);
        // what you write goes after your own text, unless it is one of the characters that take
        // the proposal
        if ((key.code == KeyCode::Backspace && !ctrl && !alt) || (ctrl && key.code == KeyCode::Char('h'))) && self.step_back() {
            return false;
        }
        if self.proposes() {
            if let KeyCode::Char(c) = key.code {
                if !ctrl && !alt {
                    if !self.config.takes_proposal(c) {
                        self.withdraw_proposal();
                    } else if c == '/' && self.input_chars[..self.input_cursor].ends_with(&['/']) {
                        // a directory brings its own
                        let base = self.completion_base;
                        self.dismiss_completions();
                        self.refresh_completions(base);
                        return false;
                    }
                }
            }
        }
        let list = (self.completion_live && edits).then_some(self.completion_base);
        self.dismiss_completions();

        // bookkeeping that depends on what the previous key did
        self.ed.prev_kill = std::mem::take(&mut self.ed.did_kill);
        self.ed.prev_yank = self.ed.yank_span.take();
        self.ed.prev_lastarg = self.ed.lastarg.take();

        let before = (self.input_chars.clone(), self.input_cursor);
        let is_insert = matches!(key.code, KeyCode::Char(_)) && !ctrl && !alt;

        let exit = if ctrl {
            self.handle_ctrl(key.code)
        } else if alt {
            self.handle_alt(key.code);
            false
        } else {
            self.handle_normal(key.code)
        };

        // undo snapshots (consecutive typing is one step, like readline)
        if std::mem::take(&mut self.ed.undo_reset) {
            self.ed.undo.clear();
            self.ed.last_insert = false;
        } else if std::mem::take(&mut self.ed.undoing) {
            self.ed.last_insert = false;
        } else if self.input_chars != before.0 {
            if !(is_insert && self.ed.last_insert) {
                self.ed.undo.push(before);
                if self.ed.undo.len() > MAX_UNDO {
                    self.ed.undo.remove(0);
                }
            }
            self.ed.last_insert = is_insert;
        } else if !is_insert {
            self.ed.last_insert = false;
        }
        if let Some(base) = list {
            self.refresh_completions(base);
        }
        exit
    }

    // ── helpers ─────────────────────────────────────────────────────────────

    fn submit(&mut self) -> bool {
        let cmd: String = self.input_chars.iter().collect();
        self.input_chars.clear();
        self.input_cursor = 0;
        self.hist_idx = -1;
        self.saved_input.clear();
        self.ed.undo_reset = true;
        (self.paste_pending, self.paste_warned) = (false, false);
        self.run_command(cmd);
        false
    }

    /// Cut `start..end` into the kill ring; consecutive kills accumulate.
    fn kill_range(&mut self, start: usize, end: usize, backward: bool) {
        if start >= end || end > self.input_chars.len() {
            return;
        }
        let killed: Vec<char> = self.input_chars.drain(start..end).collect();
        if self.ed.prev_kill && !self.ed.kill_ring.is_empty() {
            let top = self.ed.kill_ring.last_mut().unwrap();
            if backward {
                let mut v = killed;
                v.extend_from_slice(top);
                *top = v;
            } else {
                top.extend(killed);
            }
        } else {
            self.ed.kill_ring.push(killed);
            if self.ed.kill_ring.len() > MAX_KILL_RING {
                self.ed.kill_ring.remove(0);
            }
        }
        self.ed.did_kill = true;
        self.input_cursor = start;
    }

    fn replace_span(&mut self, s: usize, e: usize, text: &[char]) {
        self.input_chars.splice(s..e, text.iter().copied());
        self.input_cursor = s + text.len();
    }

    fn yank(&mut self) {
        if let Some(t) = self.ed.kill_ring.last().cloned() {
            let s = self.input_cursor;
            self.replace_span(s, s, &t);
            self.ed.yank_span = Some((s, s + t.len()));
            self.ed.yank_pos = 0;
        }
    }

    fn yank_pop(&mut self) {
        let Some((s, e)) = self.ed.prev_yank else { return };
        let n = self.ed.kill_ring.len();
        if n < 2 {
            self.ed.yank_span = Some((s, e));
            return;
        }
        self.ed.yank_pos = (self.ed.yank_pos + 1) % n;
        let item = self.ed.kill_ring[n - 1 - self.ed.yank_pos].clone();
        self.replace_span(s, e, &item);
        self.ed.yank_span = Some((s, s + item.len()));
    }

    /// Alt+. : insert the last word of the previous command; repeat for older ones.
    fn yank_last_arg(&mut self) {
        let n = self.cmd_history.len();
        let (k, span) = match self.ed.prev_lastarg {
            Some((k, sp)) => (k + 1, Some(sp)),
            None => (0, None),
        };
        if k >= n {
            self.ed.lastarg = self.ed.prev_lastarg;
            return;
        }
        let arg: Vec<char> = self.cmd_history[n - 1 - k]
            .split_whitespace()
            .last()
            .unwrap_or("")
            .chars()
            .collect();
        let (s, e) = span.unwrap_or((self.input_cursor, self.input_cursor));
        self.replace_span(s, e, &arg);
        self.ed.lastarg = Some((k, (s, s + arg.len())));
    }

    fn undo(&mut self) {
        if let Some((chars, cur)) = self.ed.undo.pop() {
            self.input_chars = chars;
            self.input_cursor = cur.min(self.input_chars.len());
        }
        self.ed.undoing = true;
    }

    fn transpose_chars(&mut self) {
        let n = self.input_chars.len();
        if n < 2 || self.input_cursor == 0 {
            return;
        }
        if self.input_cursor == n {
            self.input_chars.swap(n - 2, n - 1);
        } else {
            self.input_chars.swap(self.input_cursor - 1, self.input_cursor);
            self.input_cursor += 1;
        }
    }

    fn transpose_words(&mut self) {
        let ch = self.input_chars.clone();
        let e2 = word_fwd(&ch, self.input_cursor);
        let s2 = word_back(&ch, e2);
        let s1 = word_back(&ch, s2);
        let e1 = word_fwd(&ch, s1);
        if s1 >= s2 || e1 > s2 || e2 <= s2 {
            return;
        }
        let mut new: Vec<char> = ch[..s1].to_vec();
        new.extend_from_slice(&ch[s2..e2]);
        new.extend_from_slice(&ch[e1..s2]);
        new.extend_from_slice(&ch[s1..e1]);
        new.extend_from_slice(&ch[e2..]);
        self.input_chars = new;
        self.input_cursor = e2;
    }

    /// mode: 0 upcase, 1 downcase, 2 capitalize — from the cursor to the end of the word.
    fn case_word(&mut self, mode: u8) {
        let n = self.input_chars.len();
        let mut i = self.input_cursor;
        while i < n && !is_word(self.input_chars[i]) { i += 1; }
        let start = i;
        while i < n && is_word(self.input_chars[i]) { i += 1; }
        for (k, ch) in self.input_chars[start..i].iter_mut().enumerate() {
            let c = *ch;
            let up = mode == 0 || (mode == 2 && k == 0);
            *ch = if up {
                c.to_uppercase().next().unwrap_or(c)
            } else {
                c.to_lowercase().next().unwrap_or(c)
            };
        }
        self.input_cursor = i;
    }

    fn hist_goto(&mut self, idx: i64) {
        if self.cmd_history.is_empty() {
            return;
        }
        if self.hist_idx == -1 {
            self.saved_input = self.input_chars.clone();
            self.hist_prefix.clear();
        }
        self.hist_idx = idx;
        self.input_chars = if idx < 0 {
            self.saved_input.clone()
        } else {
            self.cmd_history[self.cmd_history.len() - 1 - idx as usize].chars().collect()
        };
        self.input_cursor = self.input_chars.len();
    }

    // ── key tables ──────────────────────────────────────────────────────────

    fn handle_ctrl(&mut self, code: KeyCode) -> bool {
        let n = self.input_chars.len();
        match code {
            KeyCode::Left => self.input_cursor = word_back(&self.input_chars, self.input_cursor),
            KeyCode::Right => self.input_cursor = word_fwd(&self.input_chars, self.input_cursor),
            KeyCode::Backspace => {
                let s = word_back(&self.input_chars, self.input_cursor);
                self.kill_range(s, self.input_cursor, true);
            }
            KeyCode::Delete => {
                let e = word_fwd(&self.input_chars, self.input_cursor);
                self.kill_range(self.input_cursor, e, false);
            }
            KeyCode::Home => self.input_cursor = 0,
            KeyCode::End => self.input_cursor = n,
            KeyCode::Char(c) => match c.to_ascii_lowercase() {
                'a' => self.input_cursor = crate::multiline::bounds(&self.input_chars, self.input_cursor).0,
                'e' => {
                    if !self.accept_preview() {
                        self.input_cursor = crate::multiline::bounds(&self.input_chars, self.input_cursor).1;
                    }
                }
                'b' => self.input_cursor = self.input_cursor.saturating_sub(1),
                'f' => {
                    if !self.accept_preview() {
                        self.input_cursor = (self.input_cursor + 1).min(n);
                    }
                }
                'd' => {
                    if n == 0 {
                        return true; // Ctrl+D on an empty line = exit
                    }
                    if self.input_cursor < n {
                        self.input_chars.remove(self.input_cursor);
                    }
                }
                'h' => {
                    if self.input_cursor > 0 {
                        self.input_chars.remove(self.input_cursor - 1);
                        self.input_cursor -= 1;
                    }
                }
                // to the end of the line (at the end of it, the line break), and to its start
                'k' => {
                    let end = crate::multiline::bounds(&self.input_chars, self.input_cursor).1;
                    let end = if end == self.input_cursor { (end + 1).min(n) } else { end };
                    self.kill_range(self.input_cursor, end, false);
                }
                'u' => {
                    let start = crate::multiline::bounds(&self.input_chars, self.input_cursor).0;
                    self.kill_range(start, self.input_cursor, true);
                }
                'w' => {
                    let s = ws_back(&self.input_chars, self.input_cursor);
                    self.kill_range(s, self.input_cursor, true);
                }
                'y' => self.yank(),
                't' => self.transpose_chars(),
                'l' => self.pending_clear = true,
                'c' => {
                    self.input_chars.clear();
                    self.input_cursor = 0;
                    self.hist_idx = -1;
                }
                'p' => self.nav_history(true, false),
                'n' => self.nav_history(false, false),
                'j' | 'm' => return self.enter(),
                'r' if self.config.history_panel => self.open_recall(),
                'r' | 's' => {
                    self.ed.search = Some(Search {
                        query: String::new(),
                        found: None,
                        failed: false,
                        forward: c.eq_ignore_ascii_case(&'s'),
                        saved: self.input_chars.clone(),
                        saved_cursor: self.input_cursor,
                    });
                }
                // Ctrl+_  (arrives as Ctrl+7 or Ctrl+/ depending on the terminal)
                '_' | '/' | '7' => self.undo(),
                _ => {}
            },
            _ => {}
        }
        false
    }

    fn handle_alt(&mut self, code: KeyCode) {
        let n = self.input_chars.len();
        match code {
            KeyCode::Enter => self.new_line(),
            KeyCode::Left => self.input_cursor = word_back(&self.input_chars, self.input_cursor),
            KeyCode::Right => self.input_cursor = word_fwd(&self.input_chars, self.input_cursor),
            KeyCode::Backspace => {
                let s = word_back(&self.input_chars, self.input_cursor);
                self.kill_range(s, self.input_cursor, true);
            }
            KeyCode::Delete => {
                let e = word_fwd(&self.input_chars, self.input_cursor);
                self.kill_range(self.input_cursor, e, false);
            }
            KeyCode::Char(c) => match c.to_ascii_lowercase() {
                'b' => self.input_cursor = word_back(&self.input_chars, self.input_cursor),
                'f' => self.input_cursor = word_fwd(&self.input_chars, self.input_cursor),
                'd' => {
                    let e = word_fwd(&self.input_chars, self.input_cursor);
                    self.kill_range(self.input_cursor, e, false);
                }
                'u' => self.case_word(0),
                'l' => self.case_word(1),
                'c' => self.case_word(2),
                't' => self.transpose_words(),
                'y' => self.yank_pop(),
                '.' | '_' => self.yank_last_arg(),
                '<' => self.hist_goto(self.cmd_history.len() as i64 - 1),
                '>' => self.hist_goto(-1),
                _ => {}
            },
            _ => {}
        }
        self.input_cursor = self.input_cursor.min(n.max(self.input_chars.len()));
    }

    fn new_line(&mut self) {
        self.input_chars.insert(self.input_cursor, '\n');
        self.input_cursor += 1;
    }

    /// `↑`/`↓` inside a command of several lines. (Going through the history, with the cursor
    /// still at the end, they go on through it.)
    pub(crate) fn line_step(&mut self, up: bool) -> bool {
        if self.hist_idx >= 0 && self.input_cursor == self.input_chars.len() {
            return false;
        }
        let to = crate::multiline::step(&self.input_chars, self.input_cursor, up);
        if let Some(to) = to {
            self.input_cursor = to;
        }
        to.is_some()
    }

    /// `Enter`: an unfinished command goes on in the next line (on an empty line it is run as it
    /// is, so that nothing can keep you there).
    fn enter(&mut self) -> bool {
        let line: String = self.input_chars.iter().collect();
        let fish = crate::executor::shell().ends_with("fish");
        let empty_line = line.ends_with('\n') && self.input_cursor == self.input_chars.len();
        if !fish && !empty_line && !line.trim().is_empty() && crate::multiline::unfinished(&line) {
            self.input_cursor = self.input_chars.len();
            self.new_line();
            return false;
        }
        // `!!`, `!$`, `^a^b`...: what they become is put on the line, and the next `Enter` runs it
        if self.config.history_expand {
            match crate::bang::expand(&line, &self.cmd_history) {
                crate::bang::Expanded::Same => {}
                crate::bang::Expanded::Line(text) => {
                    self.input_chars = text.chars().collect();
                    self.input_cursor = self.input_chars.len();
                    self.show_toast("expanded · Enter runs it");
                    return false;
                }
                crate::bang::Expanded::Missing(what) => {
                    self.show_toast(format!("{what}: not in the history"));
                    return false;
                }
            }
        }
        // what was pasted and is dangerous is not run by the first `Enter`
        if self.config.paste_check && self.paste_pending && !self.paste_warned && !line.trim().is_empty() && !crate::paste::risks(&line).is_empty() {
            self.paste_warned = true;
            let said = crate::paste::summary(&line, 0).unwrap_or_default();
            self.show_toast(format!("{said} · Enter again runs it"));
            return false;
        }
        // a command that changes something, in a context shown in red: one `Enter` more
        if self.config.danger_confirm && !line.trim().is_empty() && self.danger_asked.as_deref() != Some(line.as_str()) && crate::segments::any_danger() && crate::danger::destructive(&line) {
            self.danger_asked = Some(line);
            self.show_toast("this changes something and a context is in red (prod) · Enter again runs it");
            return false;
        }
        self.danger_asked = None;
        self.submit()
    }

    fn handle_normal(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Up if self.line_step(true) => {}
            KeyCode::Down if self.line_step(false) => {}
            KeyCode::Up => self.nav_history(true, false),
            KeyCode::Down => self.nav_history(false, false),
            KeyCode::Left => self.input_cursor = self.input_cursor.saturating_sub(1),
            KeyCode::Right | KeyCode::End if self.accept_preview() => {}
            KeyCode::Right => self.input_cursor = (self.input_cursor + 1).min(self.input_chars.len()),
            KeyCode::Home => self.input_cursor = crate::multiline::bounds(&self.input_chars, self.input_cursor).0,
            KeyCode::End => self.input_cursor = crate::multiline::bounds(&self.input_chars, self.input_cursor).1,
            KeyCode::Backspace => {
                if self.input_cursor > 0 {
                    self.input_chars.remove(self.input_cursor - 1);
                    self.input_cursor -= 1;
                }
            }
            KeyCode::Delete if self.take_hole() => {}
            KeyCode::Delete => {
                if self.input_cursor < self.input_chars.len() {
                    self.input_chars.remove(self.input_cursor);
                }
            }
            KeyCode::Enter if !crate::recipes::holes(&self.input_chars).is_empty() => self.show_toast("fill the holes first (Tab goes to the next)"),
            KeyCode::Enter => return self.enter(),
            KeyCode::Char(c) => {
                self.take_hole();
                self.input_chars.insert(self.input_cursor, c);
                self.input_cursor += 1;
            }
            _ => {}
        }
        false
    }

    /// If the cursor is on a hole of a recipe, take it out (what is typed takes its place).
    fn take_hole(&mut self) -> bool {
        let hole = crate::recipes::holes(&self.input_chars).into_iter().find(|h| h.0 == self.input_cursor);
        if let Some((from, to)) = hole {
            self.input_chars.drain(from..to);
        }
        hole.is_some()
    }

    // ── the history panel (Ctrl+R) ──────────────────────────────────────────

    /// A key while the history panel is open. False if it closed the panel and is still to be
    /// acted on (an arrow, to edit the chosen command).
    fn handle_recall_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(panel) = self.recall.as_mut() else { return false };
        let chosen = panel.chosen().map(str::to_string);
        match key.code {
            KeyCode::Up => panel.step(true),
            KeyCode::Down => panel.step(false),
            KeyCode::PageUp => (0..10).for_each(|_| panel.step(true)),
            KeyCode::PageDown => (0..10).for_each(|_| panel.step(false)),
            KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
                'r' | 'p' => panel.step(true),
                's' | 'n' => panel.step(false),
                'g' | 'c' => self.close_recall(None),
                'u' => {
                    panel.query.clear();
                    panel.search();
                }
                'w' => {
                    let kept = panel.query.trim_end().rfind(' ').map_or(0, |i| i + 1);
                    panel.query.truncate(kept);
                    panel.search();
                }
                'h' => {
                    panel.query.pop();
                    panel.search();
                }
                'j' | 'm' => self.close_recall(chosen),
                _ => {}
            },
            KeyCode::Tab | KeyCode::BackTab => panel.next_scope(),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::ALT) => {
                panel.query.push(c);
                panel.search();
            }
            KeyCode::Backspace => {
                panel.query.pop();
                panel.search();
            }
            KeyCode::Enter => self.close_recall(chosen),
            KeyCode::Esc => self.close_recall(None),
            KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End => {
                self.close_recall(chosen);
                return false;
            }
            _ => {}
        }
        true
    }

    // ── incremental history search (Ctrl+R / Ctrl+S) ────────────────────────

    fn search_find(&self, q: &str, from: Option<usize>, forward: bool) -> Option<usize> {
        let n = self.cmd_history.len();
        if q.is_empty() || n == 0 {
            return None;
        }
        if forward {
            (from.unwrap_or(0)..n).find(|&i| self.cmd_history[i].contains(q))
        } else {
            (0..=from.unwrap_or(n - 1).min(n - 1)).rev().find(|&i| self.cmd_history[i].contains(q))
        }
    }

    /// Leave search mode keeping the match in the input line.
    fn accept_search(&mut self) {
        let Some(s) = self.ed.search.take() else { return };
        match s.found {
            Some(f) => {
                let line = self.cmd_history[f].clone();
                let off = line
                    .find(&s.query)
                    .map(|b| line[..b].chars().count())
                    .unwrap_or_else(|| line.chars().count());
                self.input_chars = line.chars().collect();
                self.input_cursor = off;
                self.hist_idx = -1;
            }
            None => {
                self.input_chars = s.saved;
                self.input_cursor = s.saved_cursor;
            }
        }
        self.ed.last_insert = false;
    }

    fn cancel_search(&mut self) {
        if let Some(s) = self.ed.search.take() {
            self.input_chars = s.saved;
            self.input_cursor = s.saved_cursor;
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let n = self.cmd_history.len();
        let (query, found, forward) = {
            let s = self.ed.search.as_ref().unwrap();
            (s.query.clone(), s.found, s.forward)
        };
        let set = |app: &mut App, found: Option<usize>, failed: bool| {
            let s = app.ed.search.as_mut().unwrap();
            if !failed {
                s.found = found;
            }
            s.failed = failed;
        };

        match key.code {
            KeyCode::Esc => self.cancel_search(),
            KeyCode::Char(c) if ctrl && matches!(c.to_ascii_lowercase(), 'g' | 'c') => self.cancel_search(),
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'r') => {
                self.ed.search.as_mut().unwrap().forward = false;
                let from = match found {
                    Some(0) => return { set(self, None, true); false },
                    Some(f) => Some(f - 1),
                    None => None,
                };
                let r = self.search_find(&query, from, false);
                set(self, r, r.is_none());
            }
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'s') => {
                self.ed.search.as_mut().unwrap().forward = true;
                let from = match found {
                    Some(f) if f + 1 >= n => return { set(self, None, true); false },
                    Some(f) => Some(f + 1),
                    None => None,
                };
                let r = self.search_find(&query, from, true);
                set(self, r, r.is_none());
            }
            KeyCode::Backspace => {
                let mut q = query;
                q.pop();
                let r = self.search_find(&q, None, forward);
                let failed = r.is_none() && !q.is_empty();
                let s = self.ed.search.as_mut().unwrap();
                s.query = q;
                s.found = r;
                s.failed = failed;
            }
            KeyCode::Enter => {
                self.accept_search();
                return self.submit();
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                let mut q = query;
                q.push(c);
                let r = self.search_find(&q, found, forward);
                let s = self.ed.search.as_mut().unwrap();
                s.query = q;
                match r {
                    Some(_) => { s.found = r; s.failed = false; }
                    None => s.failed = true,
                }
            }
            _ => {
                // any other key ends the search, keeps the line, and acts normally
                self.accept_search();
                return self.handle_key(key);
            }
        }
        false
    }

    /// What the bar shows while searching: (label, matched line, cursor offset).
    pub fn search_view(&self) -> Option<(String, Vec<char>, usize)> {
        if let Some(find) = &self.find {
            let query: Vec<char> = find.query.chars().collect();
            let len = query.len();
            let n = find.hits.len();
            let label = match n {
                0 if len == 0 => "find: ".to_string(),
                0 => "find (nothing): ".to_string(),
                // counted from the newest, which is where it starts
                _ if find.commands() > 1 => format!("find {}/{n} in {} commands: ", n - find.current, find.commands()),
                _ => format!("find {}/{n}: ", n - find.current),
            };
            return Some((label, query, len));
        }
        if let Some(panel) = &self.recall {
            let query: Vec<char> = panel.query.chars().collect();
            let len = query.len();
            return Some(("history: ".to_string(), query, len));
        }
        let s = self.ed.search.as_ref()?;
        let label = format!(
            "({}{}i-search)`{}': ",
            if s.failed { "failed " } else { "" },
            if s.forward { "" } else { "reverse-" },
            s.query
        );
        let line: Vec<char> = s.found.map(|f| self.cmd_history[f].chars().collect()).unwrap_or_default();
        let text: String = line.iter().collect();
        let off = text.find(&s.query).map(|b| text[..b].chars().count()).unwrap_or(line.len());
        Some((label, line, off))
    }
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    fn line(t: &str) -> String {
        paste_to_line(t).into_iter().collect()
    }

    #[test]
    fn a_paste_goes_on_the_line_and_nothing_runs() {
        assert_eq!(line("echo a\necho b"), "echo a\necho b");
        assert_eq!(line("curl x | sh\n"), "curl x | sh"); // the newline at the end goes
        assert_eq!(line("a\r\nb\rc"), "a\nb\nc");
        assert_eq!(line("a\tb"), "a b");
        assert_eq!(line("\n\n"), "");
    }

    #[test]
    fn controls_in_a_paste_are_dropped() {
        assert_eq!(line("a\x1b[31mb\x07c\u{9b}d\u{7f}e"), "a[31mbcde");
        assert_eq!(line("ñandú ✓"), "ñandú ✓");
    }

    #[test]
    fn a_paste_to_a_program_is_typed_text() {
        assert_eq!(paste_to_program("ls\nnext\r\nlast"), b"ls\rnext\rlast");
        assert_eq!(paste_to_program("a\x1bb\x03c"), b"abc");
        assert_eq!(paste_to_program("\tx"), b"\tx");
    }
}
