pub struct ScreenBuffer {
    parser: vt100::Parser,
    rebuilt: u32,
}

impl ScreenBuffer {
    pub fn new(rows: u16, cols: u16, history: usize) -> Self {
        Self {
            parser: vt100::Parser::new(rows.max(1), cols.max(1), history),
            rebuilt: 0,
        }
    }

    pub fn process(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.parser.set_size(rows.max(1), cols.max(1));
    }

    pub fn lines_and_cursor(&mut self) -> (Vec<String>, Option<(u16, u16)>) {
        let screen = self.parser.screen();
        let (_, cols) = screen.size();
        (
            screen.rows(0, cols).map(|line| line.trim_end().to_owned()).collect(),
            (!screen.hide_cursor()).then(|| screen.cursor_position()),
        )
    }

    pub fn rebuilt(&self) -> u32 {
        self.rebuilt
    }
}
