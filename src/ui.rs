use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block as UiBlock, BorderType, Borders, Paragraph, Wrap},
};

use crate::app::{App, Block};

// ── ANSI helpers ────────────────────────────────────────────────────────────

pub fn strip_ansi(s: &str) -> String {
    let mut result = String::new();
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek() {
                Some(&'[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if c.is_ascii_alphabetic() { break; }
                    }
                }
                Some(&']') => {
                    chars.next();
                    loop {
                        match chars.next() {
                            Some('\x07') | None => break,
                            Some('\x1b') => { chars.next(); break; }
                            _ => {}
                        }
                    }
                }
                _ => { chars.next(); }
            }
        } else {
            result.push(ch);
        }
    }
    result
}

fn ansi_to_line(s: &str) -> Line<'static> {
    let mut style = Style::default();
    Line::from(ansi_spans(s, &mut style))
}

/// Longest escape sequence that is looked for the end of; past it, the ESC is dropped and what
/// follows is text (an unterminated OSC must not swallow the rest of the output).
const MAX_ESCAPE: usize = 4096;

/// Spans of `s` with its ANSI colors applied, starting from `style` and leaving in it the
/// style in force at the end (so a colored run can continue in the next piece of text).
///
/// Every escape sequence is consumed whole, and only the colors and text attributes (SGR) mean
/// anything here: cursor movements, modes (`?25l`, `?2004h`), window titles, hyperlinks and the
/// like are dropped without leaving a trace in the text.
pub fn ansi_spans(s: &str, style: &mut Style) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut text = String::new();
    let mut chars = s.chars().peekable();
    let mut col = 0usize; // display column, for the tab stops

    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if let Some(sgr) = skip_escape(&mut chars) {
                if !text.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut text), *style));
                }
                *style = apply_sgr(*style, &sgr);
            }
        } else if ch == '\t' {
            // to the next tab stop (every 8 columns), as a terminal would
            let n = 8 - col % 8;
            text.push_str(&" ".repeat(n));
            col += n;
        } else if ch == '\x08' {
            // backspace erases what is before it in this text (`\b \b` is how programs rub out)
            if let Some(gone) = text.pop() {
                col = col.saturating_sub(char_width(gone));
            }
        } else if ch.is_control() {
            // the bell, NUL, C1 controls...: nothing to show, and nothing the terminal may get
        } else {
            col += char_width(ch);
            text.push(ch);
        }
    }

    if !text.is_empty() {
        spans.push(Span::styled(text, *style));
    }

    spans
}

/// Consume what follows an ESC. Returns the parameters of an SGR sequence (`ESC [ ... m`: the
/// colors), each `;`-separated one with its `:`-separated parts; None for everything else.
fn skip_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<Vec<Vec<u32>>> {
    match chars.next()? {
        // CSI: parameter bytes 0x30-0x3F, intermediate bytes 0x20-0x2F, one final byte 0x40-0x7E
        '[' => {
            let mut params = String::new();
            let mut private = false;
            while let Some(&c) = chars.peek() {
                if ('\x30'..='\x3f').contains(&c) {
                    private |= matches!(c, '<' | '=' | '>' | '?');
                    if params.len() < MAX_ESCAPE {
                        params.push(c);
                    }
                    chars.next();
                } else {
                    break;
                }
            }
            while chars.next_if(|c| ('\x20'..='\x2f').contains(c)).is_some() {}
            match chars.peek() {
                Some(&f) if ('\x40'..='\x7e').contains(&f) => {
                    chars.next();
                    (f == 'm' && !private).then(|| parse_sgr(&params))
                }
                // not a sequence after all (a control character, the end): leave it be
                _ => None,
            }
        }
        // OSC (title, hyperlinks, clipboard...): up to BEL or ST (ESC \)
        ']' => {
            skip_string(chars, true);
            None
        }
        // DCS, SOS, PM, APC: up to ST
        'P' | 'X' | '^' | '_' => {
            skip_string(chars, false);
            None
        }
        // a character set or a mode with intermediates (`ESC ( B`, `ESC # 8`, `ESC % G`)
        c if ('\x20'..='\x2f').contains(&c) => {
            while chars.next_if(|c| ('\x20'..='\x2f').contains(c)).is_some() {}
            chars.next_if(|c| ('\x30'..='\x7e').contains(c));
            None
        }
        // anything else is one character (`ESC =`, `ESC >`, `ESC 7`, `ESC c`...)
        _ => None,
    }
}

/// Skip a control string to its end: ST (`ESC \`), and for OSC also BEL.
fn skip_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, bel_ends: bool) {
    let mut seen = 0;
    while let Some(c) = chars.next() {
        seen += 1;
        match c {
            '\x07' if bel_ends => return,
            '\x1b' => {
                if chars.peek() == Some(&'\\') {
                    chars.next();
                }
                return; // ST, or another escape that ends it anyway
            }
            _ if seen >= MAX_ESCAPE => return,
            _ => {}
        }
    }
}

/// `1;38:2::10:20:30;4:3` -> [[1], [38, 2, 0, 10, 20, 30], [4, 3]] (an empty part is 0).
fn parse_sgr(params: &str) -> Vec<Vec<u32>> {
    if params.is_empty() {
        return vec![vec![0]];
    }
    params
        .split(';')
        .map(|g| g.split(':').map(|n| n.parse::<u32>().unwrap_or(0)).collect())
        .collect()
}

fn char_width(c: char) -> usize {
    if c.is_ascii() {
        1
    } else {
        Line::from(c.to_string()).width()
    }
}

/// The color of an extended `38`/`48` parameter: `[5, n]` or `[2, r, g, b]`, and for the `:`
/// form also `[2, colorspace, r, g, b]`.
fn extended_color(p: &[u32]) -> Option<Color> {
    let byte = |v: u32| u8::try_from(v).ok();
    match p {
        [5, n, ..] => Some(Color::Indexed(byte(*n)?)),
        [2, r, g, b] | [2, _, r, g, b, ..] => Some(Color::Rgb(byte(*r)?, byte(*g)?, byte(*b)?)),
        _ => None,
    }
}

fn apply_sgr(mut style: Style, groups: &[Vec<u32>]) -> Style {
    let mut i = 0;
    while i < groups.len() {
        let g = &groups[i];
        let code = g[0];
        match code {
            0 => style = Style::reset(),
            1 => style = style.add_modifier(Modifier::BOLD),
            2 => style = style.add_modifier(Modifier::DIM),
            3 => style = style.add_modifier(Modifier::ITALIC),
            // `4:0` is "no underline"; the other styles (`4:3` curly...) are all an underline here
            4 if g.get(1) == Some(&0) => style = style.remove_modifier(Modifier::UNDERLINED),
            4 | 21 => style = style.add_modifier(Modifier::UNDERLINED),
            7 => style = style.add_modifier(Modifier::REVERSED),
            9 => style = style.add_modifier(Modifier::CROSSED_OUT),
            22 => style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => style = style.remove_modifier(Modifier::ITALIC),
            24 => style = style.remove_modifier(Modifier::UNDERLINED),
            27 => style = style.remove_modifier(Modifier::REVERSED),
            29 => style = style.remove_modifier(Modifier::CROSSED_OUT),
            30 => style = style.fg(Color::Black),
            31 => style = style.fg(Color::Red),
            32 => style = style.fg(Color::Green),
            33 => style = style.fg(Color::Yellow),
            34 => style = style.fg(Color::Blue),
            35 => style = style.fg(Color::Magenta),
            36 => style = style.fg(Color::Cyan),
            37 => style = style.fg(Color::Gray), // ANSI 7: in ratatui `Gray`; `White` is 15
            38 | 48 | 58 => {
                // `38:2::r:g:b` is in one group; `38;2;r;g;b` takes the groups that follow
                let color = if g.len() > 1 {
                    extended_color(&g[1..])
                } else {
                    let want = match groups.get(i + 1).map(|n| n[0]) {
                        Some(5) => 2,
                        Some(2) => 4,
                        _ => 0,
                    };
                    let rest: Vec<u32> = groups[(i + 1).min(groups.len())..].iter().take(want).map(|n| n[0]).collect();
                    if want > 0 && rest.len() == want {
                        i += want;
                        extended_color(&rest)
                    } else {
                        i = groups.len(); // cannot tell where it ends: ignore the rest
                        None
                    }
                };
                match (code, color) {
                    (38, Some(c)) => style = style.fg(c),
                    (48, Some(c)) => style = style.bg(c),
                    _ => {} // 58 (underline color), or a color that does not exist
                }
            }
            39 => style = style.fg(Color::Reset),
            40 => style = style.bg(Color::Black),
            41 => style = style.bg(Color::Red),
            42 => style = style.bg(Color::Green),
            43 => style = style.bg(Color::Yellow),
            44 => style = style.bg(Color::Blue),
            45 => style = style.bg(Color::Magenta),
            46 => style = style.bg(Color::Cyan),
            47 => style = style.bg(Color::Gray),
            49 => style = style.bg(Color::Reset),
            90 => style = style.fg(Color::DarkGray),
            91 => style = style.fg(Color::LightRed),
            92 => style = style.fg(Color::LightGreen),
            93 => style = style.fg(Color::LightYellow),
            94 => style = style.fg(Color::LightBlue),
            95 => style = style.fg(Color::LightMagenta),
            96 => style = style.fg(Color::LightCyan),
            97 => style = style.fg(Color::White), // bright white (15)
            100 => style = style.bg(Color::DarkGray),
            101 => style = style.bg(Color::LightRed),
            102 => style = style.bg(Color::LightGreen),
            103 => style = style.bg(Color::LightYellow),
            104 => style = style.bg(Color::LightBlue),
            105 => style = style.bg(Color::LightMagenta),
            106 => style = style.bg(Color::LightCyan),
            107 => style = style.bg(Color::White),
            _ => {}
        }
        i += 1;
    }
    style
}

// ── Scrollback lines ────────────────────────────────────────────────────────

/// Height of the live inline viewport at the start: partial line + 3-row bar.
pub const VIEW_H: u16 = 4;
/// Rows of the live area that are not the bar's content, besides its lines and the rows under it:
/// the top slot (the head of a two-line prompt).
pub const CHROME: u16 = 1;
/// Row (inside the viewport) holding the input text.
pub const CURSOR_ROW: u16 = 2;

pub fn ansi_line(s: &str) -> Line<'static> {
    ansi_to_line(s)
}

/// Blank margin + "cwd (branch) ❯ command"
/// The first line printed when a command runs (`command_history`), after a blank margin line.
pub fn header_lines(fmt: &Option<String>, ctx: &crate::prompt::PromptCtx) -> Vec<Line<'static>> {
    let look = crate::look::get();
    let mut out = vec![gap_line()];
    let lines = crate::prompt::history_line(fmt, ctx);
    for (i, line) in lines.iter().enumerate() {
        let mut spans = prompt_spans(line);
        // a stripe at the side of the block: it begins here (the color says how it ended, in the result)
        if look.block_bar && i == 0 {
            spans.insert(0, Span::styled("▌ ", Style::default().fg(crate::theme::colors().accent)));
        }
        out.push(Line::from(spans));
    }
    out
}

/// The line before each command: empty, or a fine rule (`block_gap`) in the gradient if there is one.
pub(crate) fn gap_line() -> Line<'static> {
    gap_line_in(crossterm::terminal::size().map_or(80, |(c, _)| c as usize))
}

/// The same, for a place `cols` wide (the example of `brash-config` is narrower than the terminal).
pub(crate) fn gap_line_in(cols: usize) -> Line<'static> {
    if crate::look::get().gap != crate::look::Gap::Rule {
        return Line::from("");
    }
    let n = cols.saturating_sub(2).clamp(8, 72);
    let spans: Vec<Span<'static>> = (0..n)
        .map(|i| {
            let color = crate::look::along(i, n).unwrap_or(crate::theme::colors().border);
            Span::styled("─", Style::default().fg(color).add_modifier(Modifier::DIM))
        })
        .collect();
    Line::from(spans)
}

/// Style of a prompt token: its color from the theme (plain text keeps the terminal's).
pub fn role_style(role: crate::prompt::Role) -> Style {
    match crate::theme::colors().role(role) {
        Some(c) => Style::default().fg(c),
        // the command in the history line is dim unless the theme colors it
        None if matches!(role, crate::prompt::Role::Command | crate::prompt::Role::ResultTime) => {
            Style::default().dim()
        }
        None => Style::default(),
    }
}

/// Is this a command run with `sudo` (the word, then a space or the end of the line)?
fn is_sudo(cmd: &str) -> bool {
    let t = cmd.trim_start();
    t.strip_prefix("sudo").is_some_and(|r| r.starts_with(char::is_whitespace))
}

/// `base` with the theme's `sudo` colors (text and background) put on top of it.
fn sudo_style(base: Style) -> Style {
    let c = crate::theme::colors();
    let mut st = base;
    if let Some(fg) = c.by_key("sudo") {
        st = st.fg(fg).remove_modifier(Modifier::DIM);
    }
    if let Some(bg) = c.by_key("sudo_bg") {
        st = st.bg(bg);
    }
    st
}

fn prompt_spans(p: &[crate::prompt::Seg]) -> Vec<Span<'static>> {
    p.iter()
        .map(|s| {
            let style = if s.role == crate::prompt::Role::Command && is_sudo(&s.text) {
                sudo_style(role_style(s.role))
            } else {
                role_style(s.role)
            };
            Span::styled(s.text.clone(), style)
        })
        .collect()
}

/// The line printed when a command ends (`command_result`). `ctx.last` is that command's result.
pub fn result_lines(fmt: &Option<String>, ctx: &crate::prompt::PromptCtx) -> Vec<Line<'static>> {
    let th = crate::theme::colors();
    let (bar, time) = (crate::look::get().block_bar, crate::look::get().block_time);
    let color = if ctx.last.is_none_or(|l| l.code == 0) { th.success } else { th.error };
    crate::prompt::result_line(fmt, ctx)
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let mut spans = prompt_spans(l);
            if bar && i == 0 {
                spans.insert(0, Span::styled("▌ ", Style::default().fg(color)));
            }
            // when it ended, faint, at the end of the line
            if time && i == 0 {
                spans.push(Span::styled(format!("  {}", crate::prompt::strftime("%H:%M")), Style::default().add_modifier(Modifier::DIM)));
            }
            Line::from(spans)
        })
        .collect()
}

/// Full block (used for builtins / passthrough, which have no streaming phase).
/// Also returns how many of the lines are the header, and how many the result.
pub fn block_lines(block: &Block, fmt: &Option<String>, result_fmt: &Option<String>, history_len: usize) -> (Vec<Line<'static>>, usize, usize) {
    let ctx = crate::prompt::PromptCtx {
        cwd: &block.cwd,
        history_len,
        git_branch: block.git_branch.as_deref(),
        git_state: block.git.state,
        git: block.git.clone(),
        last: block.last,
        command: Some(&block.command),
        in_result: false,
    };
    let mut lines = header_lines(fmt, &ctx);
    let mut header = lines.len();
    if block.passthrough {
        lines.push(Line::from(Span::styled("  [interactive]", Style::default().italic().dim())));
        header += 1; // it is not output of the program
    } else {
        lines.extend(block.lines.iter().map(|l| ansi_to_line(l)));
    }
    // the line at the end: here `last` is the result of this very command
    let done = crate::prompt::PromptCtx {
        last: Some(crate::prompt::LastRun { code: block.exit_code, ms: block.duration_ms }),
        ..ctx
    };
    let result = result_lines(result_fmt, &done);
    let tail = result.len();
    lines.extend(result);
    (lines, header, tail)
}

// ── Render (live inline viewport) ───────────────────────────────────────────

/// The input row: prompt (last line of it) followed by the text being typed with its
/// cursor cell, or the Ctrl+R search label and the matched line while searching.
pub fn input_line(app: &App, with_preview: bool) -> Text<'static> {
    let (mut spans, chars, cursor): (Vec<Span<'static>>, Vec<char>, usize) =
        if let Some((label, line, off)) = app.search_view() {
            (vec![Span::styled(label, Style::default().dim())], line, off)
        } else {
            let bp = app.bar_prompt();
            (
                prompt_spans(&crate::prompt::split_last_line(&bp).1),
                app.input_chars.clone(),
                app.input_cursor,
            )
        };

    let cursor = cursor.min(chars.len());
    let line_of_cursor = chars[..cursor].iter().filter(|&&c| c == '\n').count();
    // on a line break the cursor is a blank at the end of its line
    let on_break = chars.get(cursor) == Some(&'\n');
    let at_cursor = chars.get(cursor).copied().filter(|_| !on_break).unwrap_or(' ');

    // what you type has the theme's `input` color
    let typed = match crate::theme::colors().by_key("input") {
        Some(c) => Style::default().fg(c),
        None => Style::default(),
    };
    let searching = app.search_view().is_some();
    let sudo = !searching && is_sudo(&chars.iter().collect::<String>());
    let typed = if sudo { sudo_style(typed) } else { typed };
    // the colors of what it is (not over those of `sudo`, which are a warning)
    let mut styles = if app.config.highlight && !sudo && !searching {
        let lookup = |name: &str, typing: bool| crate::completion::look_up(name, typing, &app.cwd);
        crate::highlight::kinds(&chars, cursor, &app.cwd, &lookup).iter().map(|&k| kind_style(typed, k)).collect()
    } else {
        vec![typed; chars.len()]
    };
    // what Tab proposes is underlined in the accent color: it is not yours yet
    if let Some(start) = app.proposal_start().filter(|&s| s < cursor && !searching && !app.exiting) {
        styles[start..cursor].fill(typed.fg(crate::theme::colors().accent).add_modifier(Modifier::UNDERLINED));
    }
    for (from, to) in crate::recipes::holes(&chars) {
        styles[from..to].fill(typed.fg(crate::theme::colors().warn).add_modifier(Modifier::REVERSED));
    }
    push_runs(&mut spans, &chars[..cursor], &styles[..cursor]);
    // the faint rest of the command: it starts under the cursor, which sits on its first letter
    let rest: Vec<char> = if with_preview && !app.exiting && cursor == chars.len() {
        app.preview_text().chars().collect()
    } else {
        Vec::new()
    };
    if let Some(first) = rest.first() {
        let faint = faint_style();
        spans.push(Span::styled(first.to_string(), faint.add_modifier(Modifier::REVERSED)));
        spans.push(Span::styled(rest[1..].iter().collect::<String>(), faint));
        return in_lines(spans, line_of_cursor);
    }
    let under = styles.get(cursor).copied().unwrap_or(typed);
    spans.push(if app.exiting {
        Span::styled(at_cursor.to_string(), under) // the bar stays on screen: no cursor block
    } else {
        Span::styled(at_cursor.to_string(), cursor_style(under, app.cursor_level()))
    });
    if on_break {
        spans.push(Span::raw("\n"));
    }
    if cursor + 1 < chars.len() {
        push_runs(&mut spans, &chars[cursor + 1..], &styles[cursor + 1..]);
    }
    in_lines(spans, line_of_cursor)
}

/// The cell of the cursor: its shape (`cursor_style`), and how lit it is while it blinks or breathes.
pub(crate) fn cursor_style(under: Style, level: Option<f32>) -> Style {
    use crate::look::CursorStyle;
    let accent = crate::theme::colors().accent;
    let look = crate::look::get();
    // the color it has now: the accent, or a part of the way from the background to it
    let color = match (level, crate::look::rgb_of(accent)) {
        (Some(l), Some(rgb)) if look.cursor_blink == crate::look::Blink::Breathing => crate::look::mix(crate::look::terminal_background(), rgb, l),
        _ => accent,
    };
    let off = level.is_some_and(|l| l == 0.0) && look.cursor_blink == crate::look::Blink::Blinking;
    match look.cursor {
        CursorStyle::Block if off => under,
        CursorStyle::Block if level.is_some() && look.cursor_blink == crate::look::Blink::Breathing => under.fg(color).add_modifier(Modifier::REVERSED),
        CursorStyle::Block => under.add_modifier(Modifier::REVERSED),
        CursorStyle::Underline if off => under,
        CursorStyle::Underline => under.fg(color).add_modifier(Modifier::UNDERLINED | Modifier::BOLD),
        CursorStyle::Soft if off => under,
        CursorStyle::Soft => under.fg(color).add_modifier(Modifier::BOLD),
    }
}

/// What marks the lines after the first of a command.
pub const MORE: &str = "> ";

/// `spans` as lines, cut where they have line breaks.
fn in_lines(spans: Vec<Span<'static>>, current: usize) -> Text<'static> {
    if !spans.iter().any(|s| s.content.contains('\n')) {
        return Text::from(Line::from(spans));
    }
    let mut lines: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    for span in spans {
        for (i, part) in span.content.split('\n').enumerate() {
            if i > 0 {
                // the line the cursor is in has its mark lit
                let mark = if lines.len() == current { Span::styled("▎ ", Style::default().fg(crate::theme::colors().accent).add_modifier(Modifier::BOLD)) } else { Span::styled(MORE, Style::default().dim()) };
                lines.push(vec![mark]);
            }
            if let (false, Some(line)) = (part.is_empty(), lines.last_mut()) {
                line.push(Span::styled(part.to_string(), span.style));
            }
        }
    }
    Text::from(lines.into_iter().map(Line::from).collect::<Vec<_>>())
}

/// How many rows to scroll the input so that the cursor is among the `height` shown.
fn input_scroll(app: &App, width: u16, height: u16) -> u16 {
    if !app.input_chars.contains(&'\n') || height == 0 {
        return 0;
    }
    let text = input_line(app, false);
    let line = app.input_chars[..app.input_cursor.min(app.input_chars.len())].iter().filter(|&&c| c == '\n').count();
    let upto = Text::from(text.lines.into_iter().take(line + 1).collect::<Vec<_>>());
    let row = Paragraph::new(upto).wrap(Wrap { trim: false }).line_count(width.max(1)) as u16;
    row.saturating_sub(height)
}

fn kind_style(typed: Style, kind: crate::highlight::Kind) -> Style {
    use crate::highlight::Kind;
    let c = crate::theme::colors();
    match kind {
        Kind::Plain => typed,
        Kind::Command => typed.fg(c.success),
        Kind::Unknown => typed.fg(c.error),
        Kind::Option => typed.fg(c.accent),
        Kind::Text => typed.fg(c.warn),
        Kind::Variable => typed.fg(c.branch),
        Kind::Path => typed.add_modifier(Modifier::UNDERLINED),
        Kind::Operator => typed.add_modifier(Modifier::BOLD),
        Kind::Comment => typed.add_modifier(Modifier::DIM),
    }
}

/// `chars`, as spans of those that look the same.
fn push_runs(spans: &mut Vec<Span<'static>>, chars: &[char], styles: &[Style]) {
    let mut from = 0;
    for i in 1..=chars.len() {
        if i == chars.len() || styles[i] != styles[from] {
            spans.push(Span::styled(chars[from..i].iter().collect::<String>(), styles[from]));
            from = i;
        }
    }
}

/// Rows the bar's content needs at this width (the input wraps instead of scrolling).
pub fn bar_rows(app: &App, cols: u16) -> u16 {
    if app.is_running() {
        return 1;
    }
    let n = Paragraph::new(input_line(app, false)).wrap(Wrap { trim: false }).line_count(cols.max(1));
    (n as u16).max(1)
}

/// Rows left empty under the bar (and its `under` row): `[style] bottom_margin`.
pub fn bottom_rows(app: &App) -> u16 {
    app.config.bottom_margin
}

/// How wide the prompt of the line where you type is.
pub fn prompt_width(app: &App) -> usize {
    prompt_spans(&crate::prompt::split_last_line(&app.bar_prompt()).1).iter().map(Span::width).sum()
}

/// Total height of the live area for the current input.
pub fn view_height(app: &App, cols: u16, rows: u16) -> u16 {
    let max = rows.saturating_sub(1).max(VIEW_H);
    let (top, bottom) = app.config.mode.lines();
    let extra = app.has_above_row() as u16 + app.has_under_row() as u16 + top as u16 + bottom as u16;
    (bar_rows(app, cols) + CHROME + bottom_rows(app) + extra + pin_rows(app, rows)).clamp(CHROME + 1, max)
}

/// The rows of what is pinned: its command and what it printed, in a third of the screen at most.
fn pin_rows(app: &App, rows: u16) -> u16 {
    app.pin.as_ref().map_or(0, |p| (p.lines.len() + 1).min((rows as usize / 3).max(3)) as u16)
}

fn draw_pin(frame: &mut Frame, app: &App, area: Rect) {
    let Some(pin) = app.pin.as_ref().filter(|_| area.height > 1) else { return };
    let th = crate::theme::colors();
    let name = crate::multiline::one_line(&pin.command);
    let head = format!("── pinned: {name} ");
    let fill = (area.width as usize).saturating_sub(Line::from(head.as_str()).width());
    let mut lines = vec![Line::from(Span::styled(head + &"─".repeat(fill), Style::default().fg(th.accent)))];
    let room = area.height as usize - 1;
    if pin.lines.len() > room {
        lines.extend(pin.lines[..room - 1].iter().cloned());
        lines.push(Line::from(Span::styled(format!("… {} lines more", pin.lines.len() - (room - 1)), Style::default().dim())));
    } else {
        lines.extend(pin.lines.iter().cloned());
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// What clicking a piece of a prompt copies, if it is one of those that can be copied: the branch
/// (without its decoration), the remote, the tag, the output of a segment that `copy` names, the IP addresses, the directory (whole, not as `~/..` or its last name).
fn copy_value(app: &App, seg: &crate::prompt::Seg) -> Option<String> {
    use crate::prompt::Role;
    if seg.text.trim().is_empty() {
        return None;
    }
    match seg.role {
        Role::Git(_) => app.git_branch.clone().filter(|b| !b.is_empty()),
        Role::Remote | Role::Tag | Role::Segment(true) | Role::Ip | Role::IpPublic => Some(seg.text.trim().to_string()),
        Role::Cwd | Role::Dir => Some(app.cwd.clone()).filter(|c| !c.is_empty()),
        _ => None,
    }
}

pub fn render(frame: &mut Frame, app: &App) {
    app.copyable.borrow_mut().clear();
    let area = frame.area();
    // rows, top to bottom: [pinned], output/prompt head, [above], the bar, [under], [margin]
    let (has_above, has_under) = (app.has_above_row(), app.has_under_row());
    let pinned = pin_rows(app, app.term_rows).min(area.height.saturating_sub(2));
    let mut rows = vec![Constraint::Length(pinned), Constraint::Length(1)];
    if has_above {
        rows.push(Constraint::Length(1));
    }
    let (line_top, line_bottom) = app.config.mode.lines();
    rows.push(Constraint::Min(1 + line_top as u16 + line_bottom as u16));
    if has_under {
        rows.push(Constraint::Length(1));
    }
    let below = bottom_rows(app);
    if below > 0 {
        rows.push(Constraint::Length(below));
    }
    let r = Layout::vertical(rows).split(area);
    let mut i = 0;
    let mut next = || {
        i += 1;
        r[i - 1]
    };
    draw_pin(frame, app, next());
    let top = next();
    let above = has_above.then(&mut next);
    let bar = next();
    let under = has_under.then(&mut next);

    let [al, ac, ar, ul, uc, ur] = app.bar_around();
    if let Some(row) = above {
        draw_prompts(frame, app, row, &[(al, 0, row.y), (ac, 1, row.y), (ar, 2, row.y)]);
    }
    if let Some(row) = under {
        draw_prompts(frame, app, row, &[(ul, 0, row.y), (uc, 1, row.y), (ur, 2, row.y)]);
    }

    if app.is_running() {
        let partial = app.running_line_buffer.partial();
        // (a question that is asked is on the bar)
        if !partial.is_empty() && app.waiting.is_none() {
            frame.render_widget(Paragraph::new(ansi_to_line(partial)), top);
        }
    } else {
        // first line of a two-line prompt sits above the bar
        if let (Some(head), _) = crate::prompt::split_last_line(&app.bar_prompt()) {
            frame.render_widget(Paragraph::new(Line::from(prompt_spans(&head))), top);
        }
    }

    render_bar(frame, app, bar);
}

/// The lines of the bar in the colors of the gradient (`gradient` in `[style]`), if there is one.
fn paint_gradient(frame: &mut Frame, area: Rect, line_top: bool, line_bottom: bool) {
    if crate::look::gradient_ends().is_none() || area.width < 2 {
        return;
    }
    let rows = [(line_top, area.y), (line_bottom && area.height > 1, area.y + area.height.saturating_sub(1))];
    for (on, y) in rows.into_iter().filter(|(on, _)| *on) {
        let _ = on;
        for x in 0..area.width {
            if let Some(color) = crate::look::along(x as usize, area.width as usize) {
                let cell = &mut frame.buffer_mut()[(area.x + x, y)];
                // only the line itself: a title drawn over it keeps its own color
                if matches!(cell.symbol(), "─" | "═" | "━") {
                    cell.set_fg(color);
                }
            }
        }
    }
}

/// The bar's upper line fills up as the running command advances.
fn draw_progress(frame: &mut Frame, app: &App, area: Rect) {
    let Some(p) = app.progress_shown() else { return };
    if !app.config.mode.lines().0 || area.height < 2 {
        return;
    }
    // the line goes from the accent color to the color of success as it fills up; the front is a half cell
    let th = crate::theme::colors();
    let halves = (f32::from(area.width) * 2.0 * p.clamp(0.0, 100.0) / 100.0) as u16;
    for i in 0..halves.div_ceil(2) {
        let x = area.x + i;
        let t = f32::from(i) / f32::from(area.width.max(1));
        let cell = &mut frame.buffer_mut()[(x, area.y)];
        cell.set_symbol(if i * 2 + 1 == halves { "╸" } else { "━" });
        cell.set_fg(crate::look::mix(th.accent, th.success, t));
    }
}

/// bar_top_* / bar_bottom_*: draw the prompts over the bar's border lines. Plain spaces
/// are transparent (the border line stays visible); U+00A0 (`\\_`) is a real space.
fn draw_titles(frame: &mut Frame, app: &App, area: Rect) {
    let (line_top, line_bottom) = app.config.mode.lines();
    if area.height < 2 || area.width == 0 || !line_top {
        return;
    }
    let [tl, tc, tr, bl, bc, br] = app.bar_titles();
    let (top, bottom) = (area.y, area.y + area.height - 1);
    let mut items = vec![(tl, 0, top), (tc, 1, top), (tr, 2, top)];
    if line_bottom {
        items.extend([(bl, 0, bottom), (bc, 1, bottom), (br, 2, bottom)]);
    }
    draw_prompts(frame, app, area, &items);
}

/// Draw prompts aligned (0 left, 1 center, 2 right) inside `area`, each on its row `y`.
/// Plain spaces are transparent (what is already there shows through); U+00A0 is a real space.
fn draw_prompts(frame: &mut Frame, app: &App, area: Rect, items: &[(Option<crate::prompt::Prompt>, u8, u16)]) {
    use ratatui::widgets::Widget;
    if area.width == 0 {
        return;
    }
    for (text, align, y) in items {
        let (align, y) = (*align, *y);
        let Some(text) = text else { continue };
        let line = Line::from(prompt_spans(text));
        let w = (line.width() as u16).min(area.width);
        if w == 0 {
            continue;
        }
        let x = match align {
            0 => area.x,
            1 => area.x + (area.width - w) / 2,
            _ => area.x + area.width - w,
        };
        // what a click on this prompt copies: the branch, the remote, the directory
        let mut at = x;
        for seg in text {
            let sw = Line::from(seg.text.clone()).width() as u16;
            if let Some(value) = copy_value(app, seg) {
                let visible = sw.min((x + w).saturating_sub(at));
                if visible > 0 {
                    app.copyable.borrow_mut().push((Rect::new(at, y, visible, 1), value));
                }
            }
            at = at.saturating_add(sw);
        }
        let tmp = Rect::new(x, y, w, 1);
        let mut buf = ratatui::buffer::Buffer::empty(tmp);
        line.render(tmp, &mut buf);
        for dx in 0..w {
            let src = buf[(x + dx, y)].clone();
            match src.symbol() {
                " " => {} // transparent: keep the border cell
                "\u{a0}" => {
                    let dst = &mut frame.buffer_mut()[(x + dx, y)];
                    dst.set_symbol(" ");
                    dst.set_style(src.style());
                }
                _ => frame.buffer_mut()[(x + dx, y)] = src,
            }
        }
    }
}

fn render_bar(frame: &mut Frame, app: &App, area: Rect) {
    render_bar_body(frame, app, area);
    let (top, bottom) = app.config.mode.lines();
    paint_gradient(frame, area, top, bottom);
    draw_progress(frame, app, area);
    draw_titles(frame, app, area);
    draw_run_timer(frame, app, area);
    let th = crate::theme::colors();
    if let Some(t) = app.sweep_state() {
        let y = if app.config.mode.lines().0 { area.y } else { area.y + area.height.saturating_sub(1) };
        crate::fx::sweep(frame.buffer_mut(), area, y, t, th.accent);
    }
    // after a failure the command shakes where it was shown (after the prompt and the spinner), as long as it was
    if let Some((level, seed)) = app.glitch_state().filter(|_| app.input_chars.is_empty() && !app.is_running()) {
        let (top, _) = app.config.mode.lines();
        let y = area.y + u16::from(top);
        let x = area.x + (prompt_width(app) as u16 + 2).min(area.width);
        let len = (app.glitch_cmd.chars().count() as u16).min(area.right().saturating_sub(x));
        if len > 0 && y < area.bottom() {
            let rect = Rect::new(x, y, len, 1);
            let ghost: String = app.glitch_cmd.chars().take(len as usize).collect();
            frame.buffer_mut().set_string(x, y, ghost, Style::default().fg(th.error));
            crate::fx::glitch(frame.buffer_mut(), rect, level, seed, th.error);
        }
    }
}

/// How long the command has been running, at the right end of the bar's upper line, in a color that
/// goes from the accent to the warning as the line is read (or along the gradient, if there is one).
/// It takes only cells of the line itself: a title is not covered.
fn draw_run_timer(frame: &mut Frame, app: &App, area: Rect) {
    let Some(text) = app.run_timer_text() else { return };
    if !app.config.mode.lines().0 || area.width < 24 {
        return;
    }
    let label = format!(" {text} ");
    let len = label.chars().count() as u16;
    let x0 = area.x + area.width - len - 2;
    let th = crate::theme::colors();
    let buf = frame.buffer_mut();
    if !(x0..x0 + len).all(|x| matches!(buf[(x, area.y)].symbol(), "─" | "═" | "━" | "╌" | " ")) {
        return;
    }
    for (i, ch) in label.chars().enumerate() {
        let x = x0 + i as u16;
        let t = i as f32 / (len.max(2) - 1) as f32;
        let color = crate::look::along((x - area.x) as usize, area.width as usize).unwrap_or_else(|| crate::look::mix(th.accent, th.warn, t));
        let cell = &mut buf[(x, area.y)];
        cell.set_symbol(&ch.to_string());
        cell.set_fg(color);
        cell.set_style(Style::default().fg(color).add_modifier(Modifier::BOLD));
    }
}

/// `bar_command_right`: at the right end of the last row of the typed command, in the room
/// the text leaves (it is cut, never drawn over what you type).
fn draw_command_right(frame: &mut Frame, app: &App, area: Rect, line_top: bool, line_bottom: bool) {
    // a short message (how to select text, that something was copied) takes this place for a few
    // seconds, over what would be there
    let toast = app.toast_text();
    // the upgrade's news is not a passing message: it stays while it is true
    let toast = toast.map(str::to_string).or_else(|| app.block_hint()).or_else(crate::upgrade::notice);
    // a new release, said faintly where the right prompt goes, only if it fits whole
    let news = crate::upgrade::available();
    let prompt = app.bar_command_right();
    if toast.is_none() && news.is_none() && prompt.is_none() {
        return;
    }
    let inner = area.height.saturating_sub(line_top as u16 + line_bottom as u16);
    if inner == 0 || area.width < 3 {
        return;
    }
    let y = area.y + line_top as u16 + inner - 1;
    // where the typed text ends on that row (the cursor cell counts)
    let used = (area.x..area.x + area.width)
        .rev()
        .find(|&x| {
            let c = &frame.buffer_mut()[(x, y)];
            c.symbol() != " " || c.modifier.contains(Modifier::REVERSED)
        })
        .map_or(area.x, |x| x + 2);
    if used >= area.x + area.width {
        return;
    }
    let room = Rect::new(used, y, area.x + area.width - used, 1);
    if let Some(text) = toast {
        // right-aligned, cut to what fits, with a space of margin at each end. The warning color
        // is the background (the text takes the terminal's own background color, by reverse
        // video): it is seen in any theme, and the text always has contrast against it.
        let nerd = crate::look::get().icons == crate::look::Icons::Nerd;
        let waiting = app.toasts_waiting();
        let badge = if waiting > 0 { format!(" +{waiting}") } else { String::new() };
        let icon = toast_icon(&text, nerd);
        let reserved = 5 + icon.chars().count() + badge.chars().count() + if nerd { 2 } else { 0 };
        let cap = room.width.saturating_sub(reserved as u16) as usize;
        let total = text.chars().count();
        // too long for the room: after a moment it moves along, so that all of it can be read
        let fits: String = if total > cap && cap > 2 && app.config.animations {
            let offset = (app.toast_age().unwrap_or(0).saturating_sub(900) / 90) as usize;
            let offset = offset.min(total - cap + 1);
            if offset == 0 { text.chars().take(cap).collect() } else { format!("…{}", text.chars().skip(offset).take(cap - 1).collect::<String>()) }
        } else {
            text.chars().take(cap).collect()
        };
        let label = format!(" {icon} {fits}{badge} ");
        let len = Line::from(label.clone()).width() as u16;
        let warn = crate::theme::colors().warn;
        let faded_from = crate::look::rgb_of(warn);
        let mut style = Style::default().fg(warn).add_modifier(Modifier::REVERSED | Modifier::BOLD);
        // the last moments: the color goes into the terminal's background a little at a time (with
        // colors that are not RGB there is no in-between: it goes faint)
        let mut cap_color = warn;
        if let Some(level) = app.toast_level() {
            if let Some(from) = faded_from {
                let base = crate::look::terminal_background();
                let bg = crate::look::mix(base, from, level);
                cap_color = bg;
                style = Style::default().bg(bg).fg(crate::look::mix(bg, base, (level * 2.0).min(1.0))).add_modifier(Modifier::BOLD);
            } else {
                style = Style::default().fg(warn).add_modifier(Modifier::REVERSED | Modifier::DIM);
            }
        }
        let at = Rect::new(room.x + room.width - len - 1 - if nerd { 1 } else { 0 }, y, len, 1);
        frame.render_widget(Paragraph::new(Span::styled(label, style)), at);
        // rounded ends (a Nerd Font has the half circles)
        if nerd && at.x > room.x {
            // (they fade with the rest, in the color the label has now)
            let mut cap = Style::default().fg(cap_color);
            if app.toast_level().is_some() && cap_color == warn {
                cap = cap.add_modifier(Modifier::DIM);
            }
            frame.render_widget(Paragraph::new(Span::styled("\u{e0b6}", cap)), Rect::new(at.x - 1, y, 1, 1));
            frame.render_widget(Paragraph::new(Span::styled("\u{e0b4}", cap)), Rect::new(at.x + len, y, 1, 1));
        }
        return;
    }
    if let Some(text) = news {
        let len = Line::from(text.as_str()).width() as u16;
        if len < room.width {
            let at = Rect::new(room.x + room.width - len - 1, y, len, 1);
            frame.render_widget(Paragraph::new(Span::styled(text, faint_style())), at);
            return;
        }
    }
    draw_prompts(frame, app, room, &[(prompt, 2, y)]);
}

/// The icon of a message: it worked, it did not, or it only says something.
fn toast_icon(text: &str, nerd: bool) -> &'static str {
    let t = text.to_lowercase();
    let bad = t.starts_with("no ") || ["failed", "cannot", "error", "needs ", "not "].iter().any(|w| t.contains(w));
    let good = ["copied", "kept", "pinned", "marked", "loaded", "saved", "written", "keeps it"].iter().any(|w| t.contains(w));
    match (bad, good, nerd) {
        (true, _, true) => "\u{f071}",
        (true, _, false) => "⚠",
        (_, true, true) => "\u{f00c}",
        (_, true, false) => "✓",
        (_, _, true) => "\u{f05a}",
        _ => "ℹ",
    }
}

/// The theme's color of the suggestions; the terminal's own colors are dimmed on top, an
/// exact one is already the gray it should be.
fn faint_style() -> Style {
    match crate::theme::colors().by_key("preview") {
        Some(c @ (Color::Rgb(..) | Color::Indexed(_))) => Style::default().fg(c),
        Some(c) => Style::default().fg(c).add_modifier(Modifier::DIM),
        None => Style::default().add_modifier(Modifier::DIM),
    }
}

/// Where the answers of a question are inside its list, to underline the one that `Enter` gives.
fn default_in(inner: &[char], key: &str) -> Option<(usize, usize)> {
    let sep = if inner.contains(&',') { ',' } else { '/' };
    let mut start = 0;
    for part in inner.split(|&c| c == sep) {
        let text: String = part.iter().collect();
        if text.trim() == key {
            let lead = part.iter().take_while(|c| c.is_whitespace()).count();
            return Some((start + lead, start + lead + key.chars().count()));
        }
        start += part.len() + 1;
    }
    None
}

/// The question of a command that waits, as the bar shows it: the question in bold, its list of
/// answers in the accent color (the one `Enter` gives underlined), what you have typed, the cursor.
fn ask_spans(app: &App, ask: &crate::ask::Ask, room: usize) -> Vec<Span<'static>> {
    let th = crate::theme::colors();
    let question: Vec<char> = ask.prompt.trim_end().chars().collect();
    let typed = app.ask_typed();
    // the question gives way, from its beginning, to what is typed
    let avail = room.saturating_sub(Line::from(typed.as_str()).width() + 2);
    let cut = if question.len() > avail && avail > 1 { question.len() - (avail - 1) } else { 0 };
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let listed = Style::default().fg(th.accent).add_modifier(Modifier::BOLD);
    let (ga, gb) = ask.group.unwrap_or((usize::MAX, usize::MAX));
    let default = match &ask.kind {
        crate::ask::Kind::Choices(c) => c.iter().find(|c| c.default).map(|c| c.key.clone()),
        _ => None,
    };
    let underlined = default.and_then(|key| {
        let inner: Vec<char> = question.get(ga + 1..gb.saturating_sub(1))?.to_vec();
        default_in(&inner, &key).map(|(a, b)| (ga + 1 + a, ga + 1 + b))
    });
    let (ua, ub) = underlined.unwrap_or((usize::MAX, usize::MAX));
    let style_at = |i: usize| match i {
        i if i >= ua && i < ub => listed.add_modifier(Modifier::UNDERLINED),
        i if i >= ga && i < gb => listed,
        _ => bold,
    };
    let mut spans: Vec<Span<'static>> = Vec::new();
    if cut > 0 {
        spans.push(Span::styled("…", Style::default().dim()));
    }
    let mut run = String::new();
    let mut run_style = None;
    for (i, &c) in question.iter().enumerate().skip(cut) {
        let s = style_at(i);
        if run_style.is_some_and(|r| r != s) {
            spans.push(Span::styled(std::mem::take(&mut run), run_style.unwrap_or(bold)));
        }
        run_style = Some(s);
        run.push(c);
    }
    if !run.is_empty() {
        spans.push(Span::styled(run, run_style.unwrap_or(bold)));
    }
    spans.push(Span::raw(" "));
    let secret = ask.kind == crate::ask::Kind::Secret;
    spans.push(if secret { Span::styled(typed, Style::default().dim()) } else { Span::raw(typed) });
    spans.push(Span::styled(" ", Style::default().add_modifier(Modifier::REVERSED)));
    spans
}

/// The bar while the command waits for you: the question where you answer, with what can be answered.
fn draw_ask(frame: &mut Frame, app: &App, ask: &crate::ask::Ask, area: Rect, borders: Borders) {
    let th = crate::theme::colors();
    let border = UiBlock::default().borders(borders).border_type(BorderType::Plain).border_style(Style::default().fg(th.warn));
    let mut spans = prompt_spans(&crate::prompt::split_last_line(&app.bar_prompt()).1);
    spans.push(Span::styled("? ", Style::default().fg(th.warn).add_modifier(Modifier::BOLD)));
    let used: usize = spans.iter().map(Span::width).sum();
    let hint = ask.hint();
    let hint_w = Line::from(hint.as_str()).width();
    let width = area.width as usize;
    // the hint goes at the right if the question and the answer leave room for it
    let question = ask_spans(app, ask, width.saturating_sub(used + 1));
    let q_w: usize = question.iter().map(Span::width).sum();
    spans.extend(question);
    frame.render_widget(Paragraph::new(Line::from(spans)).block(border), area);
    let top = borders.contains(Borders::TOP) as u16;
    let room = width.saturating_sub(used + q_w);
    if hint_w + 3 <= room && area.height > top {
        let at = Rect::new(area.x + area.width - hint_w as u16 - 1, area.y + top, hint_w as u16, 1);
        frame.render_widget(Paragraph::new(Span::styled(hint, Style::default().fg(th.accent))), at);
    }
}

fn render_bar_body(frame: &mut Frame, app: &App, area: Rect) {
    let th = crate::theme::colors();
    let (line_top, line_bottom) = app.config.mode.lines();
    let mut borders = Borders::NONE;
    if line_top {
        borders |= Borders::TOP;
    }
    if line_bottom {
        borders |= Borders::BOTTOM;
    }
    let border = UiBlock::default()
        .borders(borders)
        .border_type(crate::look::get().border)
        .border_style(if app.flash_active() {
            Style::default().fg(th.accent).add_modifier(Modifier::BOLD)
        } else if let Some(level) = app.breath() {
            Style::default().fg(crate::look::mix(th.border, th.accent, level))
        } else {
            Style::default().fg(th.border)
        });

    if app.is_running() {
        if let Some(ask) = app.waiting.as_ref() {
            draw_ask(frame, app, ask, area, borders);
            return;
        }
        // the same prompt as always, then the spinner, then the command that runs (dim)
        let mut spans = prompt_spans(&crate::prompt::split_last_line(&app.bar_prompt()).1);
        spans.push(Span::styled(app.spinner_char().to_string(), Style::default().fg(th.warn)));
        spans.push(Span::raw(" "));
        if let Some(next) = &app.typing_next {
            // the line of the next one, while this one runs
            spans.push(Span::styled("then ❯ ", Style::default().fg(th.accent).add_modifier(Modifier::BOLD)));
            spans.push(Span::raw(next.clone()));
            spans.push(Span::styled(" ", Style::default().add_modifier(Modifier::REVERSED)));
            spans.push(Span::styled("  ⏎ wait for this one · esc", Style::default().dim()));
        } else {
            spans.push(Span::styled(crate::multiline::one_line(&app.running_command), Style::default().dim()));
        }
        if let Some(next) = app.queue.first().filter(|_| app.typing_next.is_none()) {
            let more = match app.queue.len() {
                1 => String::new(),
                n => format!(" (+{})", n - 1),
            };
            spans.push(Span::styled(format!("  then: {}{more}", crate::multiline::one_line(next)), Style::default().fg(th.accent)));
        }
        if let Some(p) = app.progress.filter(|_| app.typing_next.is_none()) {
            spans.push(Span::styled(format!(" {p}%"), Style::default().fg(th.success)));
        }
        if let Some(eta) = app.eta_text().filter(|_| app.typing_next.is_none()) {
            spans.push(Span::styled(format!("  {eta}"), Style::default().fg(th.warn)));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).block(border),
            area,
        );
        draw_command_right(frame, app, area, line_top, line_bottom);
    } else {
        frame.render_widget(
            {
                let inner = border.inner(area);
                let scroll = input_scroll(app, inner.width, inner.height);
                Paragraph::new(input_line(app, true)).wrap(Wrap { trim: false }).scroll((scroll, 0)).block(border)
            },
            area,
        );
        draw_command_right(frame, app, area, line_top, line_bottom);
    }
}

#[cfg(test)]
mod ansi_tests {
    use super::*;

    fn plain(s: &str) -> String {
        ansi_line(s).spans.iter().map(|s| s.content.to_string()).collect()
    }

    #[test]
    fn tabs_become_spaces_up_to_the_next_stop() {
        assert_eq!(plain("a\tb"), "a       b"); // `a` and seven spaces: b is in column 8
        assert_eq!(plain("\tx"), "        x");
        assert_eq!(plain("12345678\tx"), "12345678        x");
        assert_eq!(plain("日\tx"), "日      x"); // a wide character takes two columns
        // colors do not move the stops
        assert_eq!(plain("\x1b[31mab\x1b[0m\tc"), "ab      c");
        // what git prints
        assert_eq!(plain("\tmodified:   src/main.rs"), "        modified:   src/main.rs");
    }

    #[test]
    fn a_backspace_rubs_out_the_character_before_it() {
        assert_eq!(plain("ab\x08c"), "ac");
        assert_eq!(plain("abc\x08 \x08"), "ab");
        assert_eq!(plain("\x08x"), "x"); // nothing to rub out
        assert_eq!(plain("a\x08\x08\x08b"), "b");
    }

    #[test]
    fn controls_that_mean_nothing_here_are_dropped() {
        assert_eq!(plain("a\x07b\x00c\u{9b}d\u{9d}e\u{7f}f"), "abcdef");
        assert_eq!(plain("tab\tand\u{85}next"), "tab     andnext");
    }

    fn runs(s: &str) -> Vec<(String, Option<Color>, Option<Color>)> {
        ansi_line(s).spans.iter().map(|sp| (sp.content.to_string(), sp.style.fg, sp.style.bg)).collect()
    }

    #[test]
    fn sequences_that_are_not_colors_leave_no_trace() {
        for (input, shown) in [
            ("a\x1b[?25lb", "ab"),                            // hide the cursor
            ("a\x1b[?2004hb\x1b[?2004l", "ab"),               // bracketed paste on and off
            ("a\x1b[2K\x1b[1G\x1b[10;20Hb", "ab"),            // erase line, column, position
            ("a\x1b[1;5Ab", "ab"),                            // cursor with parameters
            ("a\x1b[?1049h\x1b[?1049lb", "ab"),
            ("a\x1b]0;a title\x07b", "ab"),                  // OSC ended by BEL
            ("a\x1b]0;a title\x1b\\b", "ab"),                // OSC ended by ST
            ("a\x1b]8;;http://x.org\x1b\\link\x1b]8;;\x1b\\b", "alinkb"), // a hyperlink keeps its text
            ("a\x1bP1$r0m\x1b\\b", "ab"),                    // DCS
            ("a\x1b_Gf=24;AAAA\x1b\\b", "ab"),               // APC (kitty graphics)
            ("a\x1b(Bb\x1b)0c", "abc"),                      // character sets
            ("a\x1b=b\x1b>c\x1b7d\x1b8e", "abcde"),          // keypad, save/restore cursor
            ("a\x1b[<1u b", "a b"),                           // private final byte
            ("a\x1b[38;2;1;2m b", "a b"),                     // a color cut short
        ] {
            assert_eq!(plain(input), shown, "{input:?}");
        }
    }

    #[test]
    fn a_broken_sequence_does_not_eat_the_text() {
        assert_eq!(plain("a\x1b"), "a");
        assert_eq!(plain("a\x1b["), "a");
        assert_eq!(plain("a\x1b[1"), "a");
        assert_eq!(plain("a\x1b[\nb"), "ab"); // the line break is not shown either
        // an OSC that never ends takes at most MAX_ESCAPE characters
        let long = format!("x\x1b]0;{}tail", "y".repeat(MAX_ESCAPE + 10));
        assert!(plain(&long).starts_with('x') && plain(&long).len() < 40, "{}", plain(&long).len());
    }

    #[test]
    fn colors_in_every_notation() {
        let red = Some(Color::Red);
        assert_eq!(runs("\x1b[31mr\x1b[0mn"), vec![("r".into(), red, None), ("n".into(), Some(Color::Reset), Some(Color::Reset))]);
        assert_eq!(runs("\x1b[41mx")[0].2, red);
        // 256 colors, both notations
        assert_eq!(runs("\x1b[38;5;208mx")[0].1, Some(Color::Indexed(208)));
        assert_eq!(runs("\x1b[38:5:208mx")[0].1, Some(Color::Indexed(208)));
        assert_eq!(runs("\x1b[48;5;17mx")[0].2, Some(Color::Indexed(17)));
        // true color: `;`, `:` and `:` with the (empty) color space
        let c = Some(Color::Rgb(10, 20, 30));
        assert_eq!(runs("\x1b[38;2;10;20;30mx")[0].1, c);
        assert_eq!(runs("\x1b[38:2:10:20:30mx")[0].1, c);
        assert_eq!(runs("\x1b[38:2::10:20:30mx")[0].1, c);
        assert_eq!(runs("\x1b[48:2::10:20:30mx")[0].2, c);
        // what follows a color in the same sequence still applies
        let both = ansi_line("\x1b[38;2;10;20;30;1;4mx").spans[0].style;
        assert_eq!(both.fg, c);
        assert!(both.add_modifier.contains(Modifier::BOLD | Modifier::UNDERLINED));
        // a value that is no color is ignored, not wrapped around (256 used to become 0)
        assert_eq!(runs("\x1b[38;5;256mx")[0].1, None);
        assert_eq!(runs("\x1b[38;2;300;0;0mx")[0].1, None);
    }

    #[test]
    fn white_and_bright_white_are_not_swapped() {
        // ratatui: `Gray` is ANSI 7 (SGR 37/47), `White` is ANSI 15 (SGR 97/107)
        assert_eq!(runs("\x1b[37mx")[0].1, Some(Color::Gray));
        assert_eq!(runs("\x1b[97mx")[0].1, Some(Color::White));
        assert_eq!(runs("\x1b[47mx")[0].2, Some(Color::Gray));
        assert_eq!(runs("\x1b[107mx")[0].2, Some(Color::White));
        // and the whole range is there, normal and bright
        let names = [Color::Black, Color::Red, Color::Green, Color::Yellow, Color::Blue, Color::Magenta, Color::Cyan, Color::Gray];
        let bright = [Color::DarkGray, Color::LightRed, Color::LightGreen, Color::LightYellow, Color::LightBlue, Color::LightMagenta, Color::LightCyan, Color::White];
        for i in 0..8u32 {
            assert_eq!(runs(&format!("\x1b[{}mx", 30 + i))[0].1, Some(names[i as usize]));
            assert_eq!(runs(&format!("\x1b[{}mx", 90 + i))[0].1, Some(bright[i as usize]));
            assert_eq!(runs(&format!("\x1b[{}mx", 40 + i))[0].2, Some(names[i as usize]));
            assert_eq!(runs(&format!("\x1b[{}mx", 100 + i))[0].2, Some(bright[i as usize]));
        }
    }

    #[test]
    fn attributes_come_and_go() {
        let m = |s: &str| ansi_line(s).spans.last().unwrap().style.add_modifier;
        assert!(m("\x1b[9mx").contains(Modifier::CROSSED_OUT));
        assert!(!m("\x1b[9;29mx").contains(Modifier::CROSSED_OUT));
        assert!(m("\x1b[4:3mx").contains(Modifier::UNDERLINED)); // curly underline
        assert!(!m("\x1b[4;4:0mx").contains(Modifier::UNDERLINED)); // `4:0`: none
        assert!(m("\x1b[21mx").contains(Modifier::UNDERLINED)); // double underline
        assert!(m("\x1b[mx").is_empty()); // an empty sequence is a reset
    }
}

#[cfg(test)]
mod sudo_tests {
    use super::is_sudo;

    #[test]
    fn only_the_sudo_word_counts() {
        assert!(is_sudo("sudo ls"));
        assert!(is_sudo("  sudo\tapt update"));
        assert!(is_sudo("sudo "));
        assert!(!is_sudo("sudo"));
        assert!(!is_sudo("sudoedit x"));
        assert!(!is_sudo("echo sudo ls"));
    }
}
