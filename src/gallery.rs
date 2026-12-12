//! `brash --themes`: the themes in a list, each shown on your own bar as you move through them;
//! `Enter` writes the chosen one in `brash.conf`. And `brash --import-base16`, which makes a theme
//! of one of the many base16 schemes.

use std::io;
use std::path::PathBuf;

use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{layout::Rect, Terminal};

use crate::app::App;

/// `text` (a `brash.conf`) with `theme = "name"` in `[style]`: in place of the one there, or new.
pub fn with_theme(text: &str, name: &str) -> String {
    let entry = format!("theme = \"{name}\"");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let (mut in_style, mut header, mut found) = (false, None, false);
    for (i, line) in lines.iter_mut().enumerate() {
        let code = crate::config::strip_comment(line).trim().to_string();
        if code.starts_with('[') {
            in_style = code.eq_ignore_ascii_case("[style]");
            if in_style {
                header = Some(i);
            }
        } else if in_style && code.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("theme")) {
            *line = entry.clone();
            found = true;
        }
    }
    if !found {
        match header {
            Some(i) => lines.insert(i + 1, entry),
            None => lines.extend(["[style]".to_string(), entry]),
        }
    }
    lines.join("\n") + "\n"
}

fn save(name: &str) -> io::Result<PathBuf> {
    let path = crate::config::config_path().ok_or_else(|| io::Error::other("there is no home directory"))?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, with_theme(&text, name))?;
    Ok(path)
}

/// The names of the themes, the built-in ones and yours.
pub(crate) fn names() -> Vec<String> {
    crate::theme::list().iter().map(|n| n.split("  (").next().unwrap_or(n).to_string()).collect()
}

/// The steps of a change of theme (about 28 ms each).
const FADE_STEPS: u8 = 6;

/// Your bar, as the theme in use paints it, with a command that worked and one that failed.
fn sample(app: &App, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (command, code, output) in [("git status --short", 0, " M src/main.rs"), ("make deploy", 2, "make: *** No rule to make target 'deploy'.")] {
        let ctx = crate::prompt::PromptCtx {
            cwd: &app.cwd,
            history_len: 1,
            git_branch: app.git_branch.as_deref(),
            git_state: app.git_info().state,
            git: app.git_info(),
            last: Some(crate::prompt::LastRun { code, ms: 1200 }),
            command: Some(command),
            in_result: false,
        };
        lines.extend(crate::ui::header_lines(&app.config.command_history, &ctx));
        lines.push(Line::from(output));
        lines.extend(crate::ui::result_lines(&app.config.command_result, &ctx));
    }
    lines.push(Line::from(""));
    let height = crate::ui::view_height(app, width, 40);
    let Ok(mut terminal) = Terminal::new(TestBackend::new(width, height));
    if terminal.draw(|f| crate::ui::render(f, app)).is_ok() {
        let buf = terminal.backend().buffer();
        for y in 0..height {
            let spans: Vec<Span> = (0..width).map(|x| Span::styled(buf[(x, y)].symbol().to_string(), buf[(x, y)].style())).collect();
            lines.push(Line::from(spans));
        }
    }
    lines
}

/// The gallery. Returns what to say when it closes.
pub fn run(app: &mut App) -> io::Result<String> {
    // dark backgrounds first, then light ones, then the terminal's own and yours
    let group = |n: &str| match crate::theme::for_light_background(n) {
        Some(false) => 0,
        Some(true) => 1,
        None => 2,
    };
    let mut all = names();
    all.sort_by_key(|n| group(n));
    let configured = app.config.theme.clone().unwrap_or_else(|| "default".to_string());
    let (mut filter, mut selected) = (String::new(), all.iter().position(|n| *n == configured).unwrap_or(0));
    // a change of theme goes through a few steps of mixed colors: (from, to, the step it is at)
    let animate = app.config.animations && crate::look::get().fade;
    let mut applied = String::new();
    let mut fading: Option<(crate::theme::Colors, crate::theme::Colors, u8)> = None;
    app.exiting = true; // (the bar is drawn without its cursor block)
    let mut terminal = ratatui::init();
    let result = loop {
        let shown: Vec<&String> = all.iter().filter(|n| n.contains(&filter.to_lowercase())).collect();
        selected = selected.min(shown.len().saturating_sub(1));
        if let Some(name) = shown.get(selected) {
            if **name != applied {
                let from = crate::theme::colors();
                crate::theme::use_theme(name, &app.config.colors);
                let to = crate::theme::colors();
                applied = name.to_string();
                if animate {
                    fading = Some((from, to, 1));
                    crate::theme::show(from.blend(&to, 1.0 / FADE_STEPS as f32));
                }
            } else if let Some((from, to, step)) = fading {
                let step = step + 1;
                if step >= FADE_STEPS {
                    crate::theme::show(to);
                    fading = None;
                } else {
                    crate::theme::show(from.blend(&to, f32::from(step) / FADE_STEPS as f32));
                    fading = Some((from, to, step));
                }
            }
        }
        let width = terminal.size()?.width;
        let list_width = (all.iter().map(|n| n.len()).max().unwrap_or(10).max(24) as u16 + 3).min(width / 2);
        app.term_cols = width.saturating_sub(list_width + 1);
        terminal.draw(|f| {
            let area = f.area();
            let room = area.height.saturating_sub(2) as usize;
            let accent = Style::default().fg(crate::theme::colors().accent).add_modifier(Modifier::REVERSED | Modifier::BOLD);
            // the themes, with a heading before each kind of background
            let mut entries: Vec<(Option<usize>, Line<'static>)> = Vec::new();
            for (i, n) in shown.iter().enumerate() {
                if i == 0 || group(shown[i - 1]) != group(n) {
                    let title = ["For dark backgrounds", "For light backgrounds", "Terminal's own and yours"][group(n)];
                    entries.push((None, Line::from(Span::styled(title, Style::default().dim().add_modifier(Modifier::BOLD)))));
                }
                entries.push((Some(i), Line::from(Span::styled(format!(" {n} "), if i == selected { accent } else { Style::default() }))));
            }
            let at = entries.iter().position(|(i, _)| *i == Some(selected)).unwrap_or(0);
            let from = (at + 1).saturating_sub(room);
            let mut list = vec![Line::from(Span::styled(format!("filter: {filter}"), Style::default().dim()))];
            list.extend(entries.into_iter().skip(from).take(room).map(|(_, l)| l));
            f.render_widget(Paragraph::new(list), Rect::new(0, 0, list_width, area.height.saturating_sub(1)));
            let right = Rect::new(list_width + 1, 0, area.width.saturating_sub(list_width + 1), area.height.saturating_sub(1));
            f.render_widget(Paragraph::new(sample(app, right.width)), right);
            let help = "↑↓ move · type to filter · Enter use it · Esc leave";
            f.render_widget(Paragraph::new(help.dim()), Rect::new(0, area.height.saturating_sub(1), area.width, 1));
        })?;
        // (drawn again now and then: what git knows arrives later)
        if !event::poll(std::time::Duration::from_millis(if fading.is_some() { 28 } else { 300 }))? {
            continue;
        }
        if let Event::Key(k) = event::read()? {
            match k.code {
            KeyCode::Up => selected = selected.saturating_sub(1),
            KeyCode::Down => selected += 1,
            KeyCode::PageUp => selected = selected.saturating_sub(10),
            KeyCode::PageDown => selected += 10,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break None,
            KeyCode::Char(c) => {
                filter.push(c);
                selected = 0;
            }
            KeyCode::Backspace => {
                filter.pop();
            }
            KeyCode::Enter => break shown.get(selected).map(|n| n.to_string()),
            KeyCode::Esc => break None,
            _ => {}
            }
        }
    };
    ratatui::restore();
    Ok(match result {
        Some(name) => {
            let path = save(&name)?;
            let mut said = format!("theme \"{name}\" written in {}: in use from now on", path.display());
            if !app.config.colors.is_empty() {
                said.push_str("\n(the colors written in brash.conf still win over those of the theme)");
            }
            said
        }
        None => "nothing changed".to_string(),
    })
}

/// The colors of a base16 scheme (`base00: "1d2021"`, also under `palette:`), and its name.
fn read_base16(text: &str) -> Result<([u32; 16], Option<String>), String> {
    let mut colors = [None; 16];
    let mut name = None;
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once(':') else { continue };
        let value = value.trim();
        // quoted, or up to a comment
        let value = match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].split(q).next().unwrap_or(""),
            _ => value.split(" #").next().unwrap_or(""),
        };
        let key = key.trim().to_lowercase();
        if matches!(key.as_str(), "scheme" | "name") {
            name = name.or_else(|| Some(value.to_string()));
        } else if let Some(n) = key.strip_prefix("base0").filter(|n| n.len() == 1) {
            if let (Ok(i), hex) = (usize::from_str_radix(n, 16), value.trim_start_matches('#')) {
                colors[i] = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6);
            }
        }
    }
    let missing: Vec<String> = (0..16).filter(|&i| colors[i].is_none()).map(|i| format!("base0{i:X}")).collect();
    if !missing.is_empty() {
        return Err(format!("it is not a base16 scheme: missing {}", missing.join(", ")));
    }
    Ok((colors.map(Option::unwrap_or_default), name))
}

/// A name for a file: lower case, with `-` for what is not a letter or a number.
fn slug(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

/// `brash --import-base16 FILE [NAME]`: write `NAME.theme` in your themes.
pub fn import(file: &str, name: Option<&str>) -> Result<String, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let (c, scheme) = read_base16(&text)?;
    let stem = std::path::Path::new(file).file_stem().map(|s| s.to_string_lossy().to_string());
    let name = slug(&name.map(String::from).or(scheme).or(stem).unwrap_or_default());
    if name.is_empty() {
        return Err("the theme needs a name: brash --import-base16 FILE NAME".into());
    }
    let dir = crate::config::config_dir().ok_or("there is no home directory")?.join("themes");
    let path = dir.join(format!("{name}.theme"));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    // accent, path, branch, success, error, warn, muted, text
    let palette = [c[0xD], c[0xC], c[0xE], c[0xB], c[0x8], c[0x9], c[0x3], c[0x5]];
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&path, crate::theme::file_from_palette(&palette, &name)))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(format!("{} written: theme = \"{name}\", or choose it with brash --themes", path.display()))
}

/// A color as hue (degrees), saturation and lightness (0 to 1).
fn to_hsl(rgb: u32) -> (f32, f32, f32) {
    let (r, g, b) = (((rgb >> 16) & 255) as f32 / 255.0, ((rgb >> 8) & 255) as f32 / 255.0, (rgb & 255) as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    if (max - min).abs() < 1e-6 {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r { ((g - b) / d).rem_euclid(6.0) } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    (h * 60.0, s, l)
}

fn from_hsl(h: f32, s: f32, l: f32) -> u32 {
    let (h, s, l) = (h.rem_euclid(360.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    (byte(r) << 16) | (byte(g) << 8) | byte(b)
}

/// The eight colors of a theme (accent, path, branch, success, error, warn, muted, text) made from one:
/// the accent is that color kept readable on a dark background, the path and the branch are its
/// neighbors in hue, and success, error and warning keep their meaning, leaning a little toward it.
pub fn palette_from(rgb: u32) -> [u32; 8] {
    let (h, s, l) = to_hsl(rgb);
    let (s, l) = (s.max(0.45), l.clamp(0.58, 0.72));
    // a hue, pulled a tenth of the way to the base's
    let toward = |hue: f32| {
        let d = (h - hue + 540.0).rem_euclid(360.0) - 180.0;
        hue + d * 0.1
    };
    [
        from_hsl(h, s, l),
        from_hsl(h + 35.0, s * 0.8, l),
        from_hsl(h - 35.0, s * 0.8, l),
        from_hsl(toward(140.0), 0.55, 0.62),
        from_hsl(toward(355.0), 0.70, 0.65),
        from_hsl(toward(40.0), 0.80, 0.65),
        from_hsl(h, 0.12, 0.45),
        from_hsl(h, 0.10, 0.88),
    ]
}

/// `brash-themes from COLOR [NAME]`: write `NAME.theme` made from one color.
pub fn from_color(color: &str, name: Option<&str>) -> Result<String, String> {
    let rgb = crate::theme::parse_color(color).map(crate::theme::spec_rgb).ok_or_else(|| format!("\"{color}\" is not a color (as #5f87ff)"))?;
    let name = slug(name.unwrap_or(&format!("from-{rgb:06x}")));
    if name.is_empty() {
        return Err("the theme needs a name".into());
    }
    let dir = crate::config::config_dir().ok_or("there is no home directory")?.join("themes");
    let path = dir.join(format!("{name}.theme"));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&path, crate::theme::file_from_palette(&palette_from(rgb), &name)))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(format!("{} written: theme = \"{name}\", or choose it with brash-themes", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_is_made_of_one_color() {
        // hue, saturation and lightness go and come back
        for rgb in [0x5f87ff, 0xff5f87, 0x808080, 0x00ff00, 0x123456] {
            let (h, s, l) = to_hsl(rgb);
            let back = from_hsl(h, s, l);
            let off = |a: u32, b: u32| ((a >> 16) & 255).abs_diff((b >> 16) & 255).max(((a >> 8) & 255).abs_diff((b >> 8) & 255)).max((a & 255).abs_diff(b & 255));
            assert!(off(rgb, back) <= 1, "{rgb:06x} {back:06x}");
        }
        let p = palette_from(0x5f87ff);
        // the accent is of the hue it came from, success is green, error is red
        assert!((to_hsl(p[0]).0 - to_hsl(0x5f87ff).0).abs() < 3.0);
        assert!((100.0..180.0).contains(&to_hsl(p[3]).0), "{:06x}", p[3]);
        let red = to_hsl(p[4]).0;
        assert!(!(25.0..325.0).contains(&red), "{red}");
        // the text is light, the muted one between
        assert!(to_hsl(p[7]).2 > 0.8 && to_hsl(p[6]).2 < 0.6);
        assert!(crate::theme::file_from_palette(&p, "x").contains(&format!("{:06x}", p[0])));
        assert!(from_color("not a color", None).unwrap_err().contains("not a color"));
    }

    #[test]
    fn the_theme_is_replaced_or_added_in_style() {
        let t = "[system]\ntheme = \"x\"\n[style]\n# theme = \"no\"\n theme = nord # mine\nmode = full\n";
        assert_eq!(with_theme(t, "dracula"), "[system]\ntheme = \"x\"\n[style]\n# theme = \"no\"\ntheme = \"dracula\"\nmode = full\n");
        assert_eq!(with_theme("[style]\nmode = full\n", "nord"), "[style]\ntheme = \"nord\"\nmode = full\n");
        assert_eq!(with_theme("[system]\ncmd = ls\n", "nord"), "[system]\ncmd = ls\n[style]\ntheme = \"nord\"\n");
        assert_eq!(with_theme("", "nord"), "[style]\ntheme = \"nord\"\n");
        // a key before any section is not a setting: it is left alone
        assert_eq!(with_theme("theme = a\n", "nord"), "theme = a\n[style]\ntheme = \"nord\"\n");
    }

    #[test]
    fn a_base16_scheme_is_read() {
        let mut text = String::from("system: \"base16\"\nname: \"Gruvbox Dark, hard\"\npalette:\n");
        for i in 0..16 {
            text.push_str(&format!("  base0{i:X}: \"#0000{i:02x}\" # a color\n"));
        }
        let (c, name) = read_base16(&text).unwrap();
        assert_eq!((c[0], c[15], name.as_deref()), (0, 15, Some("Gruvbox Dark, hard")));
        assert_eq!(slug("Gruvbox Dark, hard"), "gruvbox-dark-hard");
        assert!(read_base16("base00: 000000\n").unwrap_err().contains("base01"));
    }
}
