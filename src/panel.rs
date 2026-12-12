//! The panel that floats over the output, just above the bar: the completions of `Tab` and the
//! history of `Ctrl+R`. It takes no room, so the bar does not move; what it covers is painted
//! again when it goes.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget};

use crate::app::App;

/// The most entries shown at once.
const COMPLETIONS: usize = 10;
const HISTORY: usize = 12;
/// The most of what a completion is.
const NOTE: usize = 48;

/// The first entry to show of `n`, with room for `room` and the `selected` one in sight.
fn first(selected: usize, n: usize, room: usize) -> usize {
    (selected + 1).saturating_sub(room).min(n.saturating_sub(room))
}

fn width(s: &str) -> usize {
    Span::raw(s).width()
}

/// `text` as spans, with the places where the words of `query` are (as they are written, small
/// letters matching capitals too) in `hit` and the rest in `plain`.
fn lit(text: &str, query: &str, plain: Style, hit: Style) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let low: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let mut marked = vec![false; chars.len()];
    for word in query.split_whitespace() {
        let w: Vec<char> = word.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
        if w.is_empty() || w.len() > low.len() {
            continue;
        }
        if let Some(i) = (0..=low.len() - w.len()).find(|&i| low[i..i + w.len()] == w[..]) {
            marked[i..i + w.len()].iter_mut().for_each(|m| *m = true);
        }
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut run = String::new();
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && marked[i] != marked[i - 1] {
            spans.push(Span::styled(std::mem::take(&mut run), if marked[i - 1] { hit } else { plain }));
        }
        run.push(*c);
    }
    if !run.is_empty() {
        spans.push(Span::styled(run, if marked.last().copied().unwrap_or(false) { hit } else { plain }));
    }
    spans
}

/// `s` in at most `room` columns, with `…` where it was cut.
fn cut(s: &str, room: usize) -> String {
    if width(s) <= room {
        return s.to_string();
    }
    let mut out = String::new();
    for c in s.chars() {
        if width(&out) + width(c.encode_utf8(&mut [0; 4])) + 1 > room {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

/// `5s`, `3m`, `2h`, `4d`.
fn age(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

fn duration(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms}ms"),
        1000..=59_999 => format!("{:.1}s", ms as f64 / 1000.0),
        _ => format!("{}m{}s", ms / 60_000, ms / 1000 % 60),
    }
}

/// The last two directories of `path`, with `~` for the home.
fn short_dir(path: &str, home: &str) -> String {
    let path = match path.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
        _ => path.to_string(),
    };
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > 3 {
        format!("…/{}", parts[parts.len() - 2..].join("/"))
    } else {
        path
    }
}

/// A box at the bottom of `buf` with `rows` in it; `footer` is written on its lower edge.
/// Returns the row where it starts.
fn boxed(buf: &mut Buffer, x: u16, w: u16, rows: Vec<Line<'static>>, footer: String) -> u16 {
    let height = rows.len() as u16 + 2;
    let area = Rect::new(x, buf.area.bottom().saturating_sub(height), w, height);
    let theme = crate::theme::colors();
    Clear.render(area, buf);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(crate::look::get().border)
        .border_style(Style::default().fg(theme.border))
        .title_bottom(Line::from(Span::styled(cut(&footer, w.saturating_sub(2) as usize), Style::default().dim())).right_aligned());
    Paragraph::new(rows).block(block).render(area, buf);
    area.y
}

fn completions(app: &App, buf: &mut Buffer) -> Option<u16> {
    let (cols, avail) = (buf.area.width, buf.area.height);
    if !app.list_shown() || avail < 3 || cols < 8 {
        return None;
    }
    let n = app.completions.len();
    let room = COMPLETIONS.min(avail as usize - 2).min(n);
    let from = first(app.completion_idx, n, room);
    // a file or a directory has its icon, if there are icons (`icons` in `[style]`)
    let icon = |c: &str| if c.ends_with('/') || c.rsplit_once('.').is_some_and(|(a, e)| !a.is_empty() && !e.is_empty()) { crate::look::icon(c.trim_end_matches('/'), c.ends_with('/')) } else { "" };
    let longest = app.completions.iter().map(|c| width(c) + width(icon(c))).max().unwrap_or(0);
    // (none is marked while the list only follows what is written)
    let footer = match app.completion_chosen {
        true => format!(" {}/{n} ", app.completion_idx + 1),
        false => format!(" {n} "),
    };
    // what each one is goes in a column of its own, when somebody says
    let about = app.completions.iter().filter_map(|c| app.completion_notes.get(c)).map(|n| width(n)).max().map_or(0, |n| n.min(NOTE) + 2);
    // borders and a space at each side
    let w = (longest + about + 4).max(width(&footer) + 2).min(cols as usize) as u16;
    // under the word being completed, as far as it fits
    let before = &app.input_chars[..app.completion_base.min(app.input_chars.len())];
    let (word, lead) = match before.iter().rposition(|&c| c == '\n') {
        Some(i) => (before[i + 1..].iter().collect::<String>(), width(crate::ui::MORE)),
        None => (before.iter().collect(), crate::ui::prompt_width(app)),
    };
    let column = (lead + width(&word)) % cols as usize;
    let x = (column.saturating_sub(2) as u16).min(cols - w);
    let accent = Style::default().fg(crate::theme::colors().accent).add_modifier(Modifier::REVERSED | Modifier::BOLD);
    let inner = (w as usize).saturating_sub(4);
    // (the names first: the notes get what is left)
    let names = longest.min(inner);
    let rows = (from..from + room)
        .map(|i| {
            let name = cut(&format!("{}{}", icon(&app.completions[i]), app.completions[i]), inner);
            let note = app.completion_notes.get(&app.completions[i]).filter(|_| inner > names + 4).map(|n| cut(n, inner - names - 2));
            let chosen = i == app.completion_idx && app.completion_chosen;
            let style = if chosen { accent } else { Style::default() };
            let mut text = format!(" {name}");
            let mut spans = Vec::new();
            if let Some(note) = note {
                text.push_str(&" ".repeat(names.saturating_sub(width(&name)) + 2));
                spans.push(Span::styled(text, style));
                text = String::new();
                spans.push(Span::styled(note, if chosen { style } else { style.dim() }));
            }
            let used = spans.iter().map(Span::width).sum::<usize>() + width(&text);
            text.push_str(&" ".repeat((w as usize).saturating_sub(used + 2)));
            spans.push(Span::styled(text, style));
            Line::from(spans)
        })
        .collect();
    Some(boxed(buf, x, w, rows, footer))
}

/// The match of the history panel that is on screen row `row`, if it is on one (`avail`: the rows above the bar).
pub fn history_entry_at(app: &App, avail: u16, row: u16) -> Option<usize> {
    let panel = app.recall.as_ref()?;
    let top = app.panel_top?;
    if avail < 3 {
        return None;
    }
    let n = panel.matches.len();
    let room = HISTORY.min(avail as usize - 2).min(n.max(1));
    let from = first(panel.selected, n, room);
    // (the best is at the bottom; the first row is the edge of the box)
    let k = (row as usize).checked_sub(top as usize + 1)?;
    let i = (from + room).checked_sub(k + 1)?;
    (k < room && i >= from && i < n).then_some(i)
}

fn history(app: &App, buf: &mut Buffer) -> Option<u16> {
    let panel = app.recall.as_ref()?;
    let (cols, avail) = (buf.area.width, buf.area.height);
    if avail < 3 || cols < 20 {
        return None;
    }
    let theme = crate::theme::colors();
    let n = panel.matches.len();
    let room = HISTORY.min(avail as usize - 2).min(n.max(1));
    let from = first(panel.selected, n, room);
    let inner = cols as usize - 2;
    let home = dirs::home_dir().map(|h| h.to_string_lossy().to_string()).unwrap_or_default();
    let now = crate::recall::now();
    let faint = Style::default().dim();
    let mut rows: Vec<Line<'static>> = Vec::new();
    // the best at the bottom, next to where you type
    for i in (from..from + room).rev() {
        let Some(m) = panel.matches.get(i) else {
            rows.push(Line::from(Span::styled(" nothing matches", faint)));
            continue;
        };
        let chosen = i == panel.selected;
        // what is known of the last run, in the columns there is room for
        let about = match &m.run {
            Some(r) if inner >= 90 => format!("{:>22} {:>12} {:>7} {:>4} ", cut(&short_dir(&r.cwd, &home), 22), cut(&r.branch, 12), duration(r.ms), age(now.saturating_sub(r.at))),
            Some(r) if inner >= 60 => format!("{:>18} {:>4} ", cut(&short_dir(&r.cwd, &home), 18), age(now.saturating_sub(r.at))),
            _ => String::new(),
        };
        let columns = if inner >= 90 { 50 } else if inner >= 60 { 25 } else { 0 };
        // (an icon for the kind of command, if icons are on)
        let kind = crate::look::command_icon(&m.command);
        let command_room = inner.saturating_sub(columns + 4 + width(kind));
        let mark = match &m.run {
            Some(r) if r.code == 0 => Span::styled("✓ ", Style::default().fg(theme.success)),
            Some(_) => Span::styled("✗ ", Style::default().fg(theme.error)),
            None => Span::raw("  "),
        };
        let pointer = Span::styled(if chosen { "▸ " } else { "  " }, Style::default().fg(theme.accent).bold());
        let mut spans = vec![pointer, mark];
        if !kind.is_empty() {
            spans.push(Span::styled(kind, faint));
        }
        let text = cut(&crate::multiline::one_line(&m.command), command_room);
        let plain = if chosen { Style::default().add_modifier(Modifier::BOLD) } else { Style::default() };
        let hit = plain.fg(theme.accent).add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        for (k, c) in text.chars().enumerate() {
            spans.push(Span::styled(c.to_string(), if m.hits.contains(&k) && c != '…' { hit } else { plain }));
        }
        spans.push(Span::raw(" ".repeat(command_room.saturating_sub(width(&text)))));
        spans.push(Span::styled(format!("{about:>columns$}"), faint));
        rows.push(Line::from(spans));
    }
    let at = if n == 0 { 0 } else { panel.selected + 1 };
    let footer = format!(" {at}/{n} · {} · tab: scope · ⏎ edit · esc ", panel.scope.name());
    Some(boxed(buf, 0, cols, rows, footer))
}

fn palette(app: &App, buf: &mut Buffer) -> Option<u16> {
    let p = app.palette.as_ref()?;
    let (cols, avail) = (buf.area.width, buf.area.height);
    if avail < 3 || cols < 20 {
        return None;
    }
    let n = p.shown.len();
    // what the one chosen looks like: a few lines under the list
    let seen = p.preview_lines();
    let seen: Vec<String> = if avail as usize >= seen.len() + 7 { seen } else { Vec::new() };
    let room = HISTORY.min(avail as usize - 2 - seen.len() - usize::from(!seen.is_empty())).min(n.max(1));
    let from = first(p.selected, n, room);
    let w = cols.min(76);
    let inner = w as usize - 2;
    let theme = crate::theme::colors();
    let mut rows: Vec<Line<'static>> = (from..from + room)
        .map(|i| {
            let Some(e) = p.entry(i) else { return Line::from(Span::styled(" nothing matches", Style::default().dim())) };
            let chosen = i == p.selected;
            let how = cut(&e.how, 18);
            let title = cut(&e.title, inner.saturating_sub(width(&how) + 5));
            let pad = inner.saturating_sub(width(&title) + width(&how) + 3);
            // (a file git does not know yet is there at the end, with less color)
            let style = if chosen { Style::default().add_modifier(Modifier::BOLD) } else if e.how == "untracked" { Style::default().dim() } else { Style::default() };
            let hit = style.fg(theme.accent).add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
            let how_style = if chosen { style.fg(theme.accent) } else { style.dim() };
            let mut spans = vec![Span::styled(if chosen { "▸ " } else { "  " }, Style::default().fg(theme.accent).bold())];
            // the letters of what was typed that are in the title (and in the key or command) stand out
            spans.extend(lit(&title, &p.query, style, hit));
            spans.push(Span::raw(" ".repeat(pad)));
            spans.extend(lit(&how, &p.query, how_style, hit));
            Line::from(spans)
        })
        .collect();
    if !seen.is_empty() {
        rows.push(Line::from(Span::styled("─".repeat(inner), Style::default().dim())));
        rows.extend(seen.iter().map(|l| Line::from(Span::styled(format!(" {}", cut(l, inner.saturating_sub(2))), Style::default().dim()))));
    }
    let footer = format!(" {} · ⏎ {} · esc ", if p.query.is_empty() { "type to find".to_string() } else { p.query.clone() }, p.verb);
    Some(boxed(buf, 0, w, rows, footer))
}

fn explain(app: &App, buf: &mut Buffer) -> Option<u16> {
    let e = app.explain.as_ref()?;
    let (cols, avail) = (buf.area.width, buf.area.height);
    let line: String = app.input_chars[..app.input_cursor.min(app.input_chars.len())].iter().collect();
    // (the line became another command: this is not about it)
    let same = crate::explain::subject(&line).is_some_and(|(p, _)| e.of.split(' ').next() == Some(p.as_str()));
    if !same || avail < 3 || cols < 20 {
        return None;
    }
    let rows = e.rows(&line);
    let inner = cols as usize - 2;
    let names = rows.iter().map(|r| width(&r.0)).max().unwrap_or(0).min(inner / 3);
    let room = HISTORY.min(avail as usize - 2);
    let key = Style::default().fg(crate::theme::colors().accent).add_modifier(Modifier::BOLD);
    let more = rows.len().saturating_sub(room);
    let shown = rows
        .iter()
        .take(room)
        .map(|(name, does)| {
            let name = cut(name, names);
            let pad = names.saturating_sub(width(&name)) + 2;
            Line::from(vec![Span::styled(format!(" {name}"), key), Span::raw(" ".repeat(pad)), Span::raw(cut(does, inner.saturating_sub(names + 4)))])
        })
        .collect();
    let more = if more > 0 { format!("{more} more · ") } else { String::new() };
    Some(boxed(buf, 0, cols, shown, format!(" {} · {more}esc ", e.of)))
}

/// What can be done with a block: the key and what it does, row by row.
const BLOCK_KEYS: &[(&str, &str)] = &[
    ("↑ ↓", "other block"), ("⏎", "edit command"), ("space", "fold"),
    ("c", "copy output"), ("y", "copy command"), ("m", "copy Markdown"),
    ("e", "open in editor"), ("t", "see as table"), ("d", "compare"),
    ("s", "save as SVG"), ("w", "watch files"), ("/", "search"),
    ("j", "see as JSON"), ("p", "pin it"), ("x", "mark to save"),
    ("|", "use the output"), ("v", "side by side"),
];
/// A key and what it does.
const CELL: usize = 22;

/// The columns of keys that fit, and the rows the box takes.
fn block_help_shape(cols: u16) -> (usize, u16) {
    let columns = ((cols.saturating_sub(2)) as usize / CELL).clamp(1, 3);
    (columns, BLOCK_KEYS.len().div_ceil(columns) as u16 + 2)
}

/// How many rows the box of block mode takes, of the `avail` above the bar. 0: it is not shown.
pub fn block_help_rows(app: &App, cols: u16, avail: u16) -> u16 {
    let height = block_help_shape(cols).1;
    // some of the block has to be in sight
    if app.blocks.selected.is_some() && cols >= 24 && avail >= height + 4 { height } else { 0 }
}

/// The box with the keys of block mode, at the bottom of `buf`.
pub fn block_help(app: &App, buf: &mut Buffer) {
    let Some((i, block)) = app.blocks.selected.and_then(|i| Some((i, app.blocks.get(i)?))) else { return };
    let cols = buf.area.width;
    let (columns, height) = block_help_shape(cols);
    let area = Rect::new(0, buf.area.bottom().saturating_sub(height), cols, height);
    let theme = crate::theme::colors();
    let inner = cols as usize - 2;
    let cell = (inner / columns).max(CELL);
    let key = Style::default().fg(theme.accent).add_modifier(Modifier::BOLD);
    let rows: Vec<Line<'static>> = BLOCK_KEYS
        .chunks(columns)
        .map(|row| {
            Line::from(
                row.iter()
                    .flat_map(|(k, what)| {
                        let text = cut(what, cell.saturating_sub(7));
                        let pad = cell.saturating_sub(7 + width(&text));
                        [Span::styled(format!(" {k:<5} "), key), Span::raw(text + &" ".repeat(pad))]
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let mark = if block.ok { Span::styled("✓", Style::default().fg(theme.success)) } else { Span::styled("✗", Style::default().fg(theme.error)) };
    let command = cut(&crate::multiline::one_line(&block.command), inner.saturating_sub(24));
    let title = Line::from(vec![Span::styled(format!(" block {}/{} ", i + 1, app.blocks.len()), Style::default().add_modifier(Modifier::BOLD)), mark, Span::raw(format!(" {command} ")), Span::styled(if block.marked { "● marked " } else { "" }, key)]);
    Clear.render(area, buf);
    let frame = Block::default()
        .borders(Borders::ALL)
        .border_type(crate::look::get().border)
        .border_style(Style::default().fg(theme.border))
        .title_top(title)
        .title_bottom(Line::from(Span::styled(" esc: back to the line ", Style::default().dim())).right_aligned());
    Paragraph::new(rows).block(frame).render(area, buf);
}

/// Draw what is open over `buf` (the rows above the bar). Returns the first row it covers.
pub fn draw(app: &App, buf: &mut Buffer) -> Option<u16> {
    if app.is_running() {
        return None;
    }
    let covered = palette(app, buf).or_else(|| history(app, buf)).or_else(|| completions(app, buf)).or_else(|| explain(app, buf));
    // nothing open and nothing touched for a while: the rain falls over the blank cells
    if covered.is_none() {
        let rows = buf.area.height.saturating_sub(block_help_rows(app, buf.area.width, buf.area.height));
        return app.idle_view().map(|view| {
            crate::fx::idle(buf, rows, &view);
            0
        });
    }
    // it comes in: its colors rise from the background
    if let (Some(from), Some(level)) = (covered, app.panel_level()) {
        let area = buf.area;
        crate::look::fade_cells(buf, Rect::new(area.x, from, area.width, area.bottom().saturating_sub(from)), level);
    }
    covered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selected_entry_is_always_in_sight() {
        assert_eq!(first(0, 30, 10), 0);
        assert_eq!(first(9, 30, 10), 0);
        assert_eq!(first(10, 30, 10), 1);
        assert_eq!(first(29, 30, 10), 20);
        assert_eq!(first(2, 3, 10), 0);
    }

    #[test]
    fn what_is_shown_is_short() {
        assert_eq!(cut("abcdef", 4), "abc…");
        assert_eq!(cut("abc", 4), "abc");
        assert_eq!(age(59), "59s");
        assert_eq!(age(7200), "2h");
        assert_eq!(duration(1500), "1.5s");
        assert_eq!(short_dir("/home/u/repos/brash/src", "/home/u"), "…/brash/src");
        assert_eq!(short_dir("/home/u/x", "/home/u"), "~/x");
        assert_eq!(short_dir("/home/user2", "/home/u"), "/home/user2");
    }

    #[test]
    fn what_was_typed_stands_out_in_the_title() {
        let (plain, hit) = (Style::default(), Style::default().bold());
        let spans = lit("Search the output", "OUT sea", plain, hit);
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "Search the output");
        let marked: String = spans.iter().filter(|s| s.style == hit).map(|s| s.content.as_ref()).collect();
        assert_eq!(marked, "Seaout");
        // nothing typed: one span, as it was
        assert_eq!(lit("abc", "", plain, hit).len(), 1);
        assert!(lit("", "x", plain, hit).is_empty());
    }
}
