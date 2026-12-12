//! The last stop before the terminal: a backend that never writes a control character.
//!
//! What programs print is text we show, not instructions for the terminal. Escape sequences are
//! dropped where the text is read (`ui::ansi_spans`), but there are other ways in: C1 controls
//! (U+0080..U+009F, which xterm and VTE take as CSI/OSC even in UTF-8), bells, a directory or
//! branch with a control character in its name, a line of the history file. A cell with any of
//! them is drawn as a space, so none of it can set the title, ask the terminal questions, or touch
//! the clipboard.

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};

pub struct SafeBackend<B: Backend>(pub B);

/// The text of a cell, with no control characters (a cell that had one becomes a space).
pub fn clean_symbol(symbol: &str) -> &str {
    if symbol.chars().any(char::is_control) {
        " "
    } else {
        symbol
    }
}

impl<B: Backend> Backend for SafeBackend<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        // clone only what has to change; the rest is passed on as it is
        let mut cleaned: Vec<(u16, u16, Cell)> = Vec::new();
        let mut kept: Vec<(u16, u16, &'a Cell)> = Vec::new();
        for (x, y, cell) in content {
            if clean_symbol(cell.symbol()) != cell.symbol() {
                let mut c = cell.clone();
                c.set_symbol(" ");
                cleaned.push((x, y, c));
            } else {
                kept.push((x, y, cell));
            }
        }
        if cleaned.is_empty() {
            return self.0.draw(kept.into_iter());
        }
        // the order matters (the backend moves the cursor as little as it can): merge by position
        let mut all: Vec<(u16, u16, &Cell)> = kept;
        all.extend(cleaned.iter().map(|(x, y, c)| (*x, *y, c)));
        all.sort_by_key(|(x, y, _)| (*y, *x));
        self.0.draw(all.into_iter())
    }

    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.0.append_lines(n)
    }
    // (the output scrolls only the rows above the bar: the bar is not moved nor drawn again)
    fn scroll_region_up(&mut self, region: std::ops::Range<u16>, amount: u16) -> Result<(), Self::Error> {
        self.0.scroll_region_up(region, amount)
    }
    fn scroll_region_down(&mut self, region: std::ops::Range<u16>, amount: u16) -> Result<(), Self::Error> {
        self.0.scroll_region_down(region, amount)
    }
    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.hide_cursor()
    }
    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.show_cursor()
    }
    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.0.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.0.set_cursor_position(position)
    }
    fn clear(&mut self) -> Result<(), Self::Error> {
        self.0.clear()
    }
    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.0.clear_region(clear_type)
    }
    fn size(&self) -> Result<Size, Self::Error> {
        self.0.size()
    }
    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.0.window_size()
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn a_cell_with_a_control_character_is_drawn_as_a_space() {
        for bad in ["\u{9b}", "\u{9d}", "\x07", "\x1b", "\x08", "\x00", "\u{7f}", "a\x07"] {
            assert_eq!(clean_symbol(bad), " ", "{bad:?}");
        }
        for ok in ["a", "ñ", "✓", "日", "e\u{301}", " ", "\u{1f600}", ""] {
            assert_eq!(clean_symbol(ok), ok);
        }
    }

    #[test]
    fn nothing_but_clean_cells_reaches_the_backend() {
        let mut backend = SafeBackend(TestBackend::new(10, 1));
        let mut dirty = Cell::default();
        dirty.set_symbol("\u{9b}");
        let mut ok = Cell::default();
        ok.set_symbol("x");
        let mut bell = Cell::default();
        bell.set_symbol("\x07");
        // out of order on purpose: the draw order is kept sorted
        backend.draw([(2u16, 0u16, &bell), (1, 0, &dirty), (0, 0, &ok)].into_iter()).unwrap();
        let buf = backend.0.buffer();
        let row: Vec<&str> = (0..3).map(|x| buf[(x, 0)].symbol()).collect();
        assert_eq!(row, vec!["x", " ", " "]);
        // and what had nothing wrong is passed on untouched
        backend.draw([(0u16, 0u16, &ok)].into_iter()).unwrap();
        assert_eq!(backend.0.buffer()[(0, 0)].symbol(), "x");
    }
}
