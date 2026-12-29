use std::cell::Cell;
use std::num::NonZeroU16;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Once;

thread_local! {
    static CONTAINED: Cell<bool> = const { Cell::new(false) };
}

static QUIET: Once = Once::new();

pub struct ScreenBuffer {
    parser: vt100::Parser,
    rows: NonZeroU16,
    cols: NonZeroU16,
    history: usize,
    rebuilt: u32,
}

fn cells(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

fn read(parser: &mut vt100::Parser) -> (Vec<String>, Option<(u16, u16)>) {
    let screen = parser.screen();
    let (_, cols) = screen.size();
    (
        screen
            .rows(0, cols.get())
            .map(|line| line.trim_end().to_owned())
            .collect(),
        (!screen.hide_cursor()).then(|| screen.cursor_position()),
    )
}

impl ScreenBuffer {
    pub fn new(rows: u16, cols: u16, history: usize) -> Self {
        QUIET.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                if !CONTAINED.get() {
                    previous(info);
                }
            }));
        });
        let (rows, cols) = (cells(rows), cells(cols));
        Self {
            parser: vt100::Parser::new(rows, cols, history),
            rows,
            cols,
            history,
            rebuilt: 0,
        }
    }

    pub fn any_yet() -> bool {
        QUIET.is_completed()
    }

    pub fn process(&mut self, bytes: &[u8]) {
        if self.guarded(|parser| parser.process(bytes)).is_none() {
            self.guarded(|parser| parser.process(bytes));
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        (self.rows, self.cols) = (cells(rows), cells(cols));
        let (rows, cols) = (self.rows, self.cols);
        self.guarded(|parser| parser.set_size(rows, cols));
    }

    pub fn lines_and_cursor(&mut self) -> (Vec<String>, Option<(u16, u16)>) {
        self.guarded(read)
            .or_else(|| self.guarded(read))
            .unwrap_or_default()
    }

    pub fn rebuilt(&self) -> u32 {
        self.rebuilt
    }

    fn guarded<T>(&mut self, work: impl FnOnce(&mut vt100::Parser) -> T) -> Option<T> {
        CONTAINED.set(true);
        let done = catch_unwind(AssertUnwindSafe(|| work(&mut self.parser)));
        CONTAINED.set(false);
        match done {
            Ok(value) => Some(value),
            Err(_) => {
                self.parser = vt100::Parser::new(self.rows, self.cols, self.history);
                self.rebuilt += 1;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_800_3_a_panic_inside_the_parser_gives_a_blank_buffer_of_the_same_size_that_goes_on() {
        let mut buffer = ScreenBuffer::new(12, 40, 100);
        buffer.process(b"before");
        assert!(buffer.guarded(|_| panic!("inside the parser")).is_none());
        assert_eq!(buffer.rebuilt(), 1);
        let (lines, _) = buffer.lines_and_cursor();
        assert_eq!(lines.len(), 12);
        assert!(lines.iter().all(String::is_empty), "the old screen is gone");
        buffer.process(b"after");
        assert_eq!(buffer.lines_and_cursor().0[0], "after");
        buffer.resize(5, 20);
        assert_eq!(buffer.lines_and_cursor().0.len(), 5);
    }
}
